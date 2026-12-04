use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;

use tree_sitter::{Node, Parser};

use super::cross_file::collect_command_table;
use super::discovery::{collect_type_declarators, extract_function_name, find_child_of_kind};
use super::labels::{clean_guard_text, node_text};
use super::model::{
    AppTransition, EnumDefinition, StateMachineCandidate, TrackedVariable, TransitionType,
    VariableScope,
};
use super::transition::{
    collect_functions, extract_target_ident, extract_variant_ident, is_fault_coordinator_name,
    is_fault_state,
};

#[derive(Debug, Clone)]
pub(crate) struct TableStructSpec {
    pub(crate) struct_name: String,
    pub(crate) from_idx: usize,
    pub(crate) to_idx: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct TableTransitionRow {
    pub(crate) from: String,
    pub(crate) to: String,
    pub(crate) line: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct TransitionTable {
    pub(crate) var_name: String,
    pub(crate) line: usize,
    pub(crate) rows: Vec<TableTransitionRow>,
}

/// Collect struct definitions containing at least two fields of `enum_name`,
/// identifying the source and target field indices.
pub(crate) fn collect_table_struct_specs(
    node: Node,
    source_bytes: &[u8],
    enum_name: &str,
    out: &mut Vec<TableStructSpec>,
) {
    if node.kind() == "type_definition" {
        if let Some(struct_spec) = find_child_of_kind(node, "struct_specifier") {
            let names = collect_type_declarators(node, source_bytes);
            if let Some((from_idx, to_idx)) =
                extract_enum_pair_indices(struct_spec, source_bytes, enum_name)
            {
                for struct_name in names {
                    out.push(TableStructSpec {
                        struct_name,
                        from_idx,
                        to_idx,
                    });
                }
            }
            return;
        }
    } else if node.kind() == "struct_specifier"
        && node.parent().map(|p| p.kind()) != Some("type_definition")
    {
        if let Some(name_node) = node.child_by_field_name("name") {
            let struct_name = node_text(name_node, source_bytes);
            if let Some((from_idx, to_idx)) =
                extract_enum_pair_indices(node, source_bytes, enum_name)
            {
                out.push(TableStructSpec {
                    struct_name,
                    from_idx,
                    to_idx,
                });
            }
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_table_struct_specs(child, source_bytes, enum_name, out);
    }
}

fn extract_enum_pair_indices(
    struct_spec: Node,
    source_bytes: &[u8],
    enum_name: &str,
) -> Option<(usize, usize)> {
    let body = struct_spec.child_by_field_name("body")?;
    let mut enum_fields: Vec<(usize, String)> = Vec::new();
    let mut field_idx = 0usize;

    let mut cursor = body.walk();
    for child in body.children(&mut cursor) {
        if child.kind() != "field_declaration" {
            continue;
        }
        let type_matches = child
            .child_by_field_name("type")
            .is_some_and(|t| node_text(t, source_bytes) == enum_name);

        let mut field_names = Vec::new();
        let mut decl_cursor = child.walk();
        for fc in child.children(&mut decl_cursor) {
            if fc.kind() == "field_identifier" {
                field_names.push(node_text(fc, source_bytes));
            }
        }
        if field_names.is_empty() {
            field_names.push(String::new());
        }
        for fname in field_names {
            if type_matches {
                enum_fields.push((field_idx, fname));
            }
            field_idx += 1;
        }
    }

    if enum_fields.len() < 2 {
        return None;
    }

    let from_field = enum_fields
        .iter()
        .find(|(_, name)| {
            let lower = name.to_lowercase();
            lower.contains("from") || lower.contains("src") || lower.contains("cur")
        })
        .unwrap_or(&enum_fields[0]);

    let to_field = enum_fields
        .iter()
        .find(|(idx, name)| {
            *idx != from_field.0 && {
                let lower = name.to_lowercase();
                lower.contains("target")
                    || lower.contains("to")
                    || lower.contains("next")
                    || lower.contains("dst")
                    || lower.contains("dest")
            }
        })
        .or_else(|| enum_fields.iter().find(|(idx, _)| *idx != from_field.0))?;

    Some((from_field.0, to_field.0))
}

/// Collect transition tables (struct arrays or single struct transition entries) in a C AST.
pub(crate) fn collect_transition_tables(
    root: Node,
    source_bytes: &[u8],
    enum_def: &EnumDefinition,
) -> Vec<TransitionTable> {
    let mut specs = Vec::new();
    collect_table_struct_specs(root, source_bytes, &enum_def.name, &mut specs);
    if specs.is_empty() {
        return Vec::new();
    }

    let spec_map: HashMap<String, TableStructSpec> = specs
        .into_iter()
        .map(|s| (s.struct_name.clone(), s))
        .collect();
    let known_variants: HashSet<String> = enum_def.variants.iter().cloned().collect();
    let mut tables = Vec::new();

    collect_tables_recursive(root, source_bytes, &spec_map, &known_variants, &mut tables);
    tables
}

fn collect_tables_recursive(
    node: Node,
    source_bytes: &[u8],
    spec_map: &HashMap<String, TableStructSpec>,
    known_variants: &HashSet<String>,
    out: &mut Vec<TransitionTable>,
) {
    if node.kind() == "declaration" {
        if let Some(type_node) = node.child_by_field_name("type") {
            let type_name = node_text(type_node, source_bytes);
            let bare_type = type_name
                .strip_prefix("struct ")
                .unwrap_or(&type_name)
                .trim();
            if let Some(spec) = spec_map.get(bare_type) {
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    if child.kind() != "init_declarator" {
                        continue;
                    }
                    let Some(decl) = child.child_by_field_name("declarator") else {
                        continue;
                    };
                    let Some(var_name) = super::discovery::extract_ident_name(decl, source_bytes)
                    else {
                        continue;
                    };
                    let Some(val) = child.child_by_field_name("value") else {
                        continue;
                    };
                    if val.kind() != "initializer_list" {
                        continue;
                    }
                    let rows =
                        extract_rows_from_initializer(val, source_bytes, spec, known_variants);
                    if !rows.is_empty() {
                        out.push(TransitionTable {
                            var_name,
                            line: node.start_position().row + 1,
                            rows,
                        });
                    }
                }
            }
        }
        return;
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_tables_recursive(child, source_bytes, spec_map, known_variants, out);
    }
}

fn extract_rows_from_initializer(
    init_list: Node,
    source_bytes: &[u8],
    spec: &TableStructSpec,
    known_variants: &HashSet<String>,
) -> Vec<TableTransitionRow> {
    let elements = initializer_elements(init_list);
    if elements.is_empty() {
        return Vec::new();
    }

    let is_array_of_structs = elements.iter().any(|n| n.kind() == "initializer_list");
    if is_array_of_structs {
        let mut rows = Vec::new();
        for elem in elements {
            if elem.kind() == "initializer_list" {
                if let Some(row) =
                    extract_row_from_struct_init(elem, source_bytes, spec, known_variants)
                {
                    rows.push(row);
                }
            }
        }
        rows
    } else if let Some(row) =
        extract_row_from_struct_init(init_list, source_bytes, spec, known_variants)
    {
        vec![row]
    } else {
        Vec::new()
    }
}

fn initializer_elements(init_list: Node) -> Vec<Node> {
    let mut elems = Vec::new();
    let mut cursor = init_list.walk();
    for child in init_list.children(&mut cursor) {
        let k = child.kind();
        if k != "{" && k != "}" && k != "," && k != "comment" {
            elems.push(child);
        }
    }
    elems
}

fn extract_row_from_struct_init(
    row_node: Node,
    source_bytes: &[u8],
    spec: &TableStructSpec,
    known_variants: &HashSet<String>,
) -> Option<TableTransitionRow> {
    let elems = initializer_elements(row_node);
    let from_node = elems.get(spec.from_idx)?;
    let to_node = elems.get(spec.to_idx)?;

    let from_val = if from_node.kind() == "initializer_pair" {
        from_node.child_by_field_name("value")?
    } else {
        *from_node
    };
    let to_val = if to_node.kind() == "initializer_pair" {
        to_node.child_by_field_name("value")?
    } else {
        *to_node
    };

    let from = extract_variant_ident(from_val, source_bytes, known_variants)?;
    let to = extract_variant_ident(to_val, source_bytes, known_variants)?;
    Some(TableTransitionRow {
        from,
        to,
        line: row_node.start_position().row + 1,
    })
}

/// Find a function returning `enum_name` whose body returns >= 2 variants of `enum_name`.
pub(crate) fn find_state_query_function(
    root: Node,
    source_bytes: &[u8],
    enum_def: &EnumDefinition,
) -> Option<(String, usize)> {
    let known_variants: HashSet<String> = enum_def.variants.iter().cloned().collect();
    let mut fn_nodes = Vec::new();
    collect_functions(root, &mut fn_nodes);

    for fn_node in fn_nodes {
        let returns_enum = fn_node
            .child_by_field_name("type")
            .is_some_and(|t| node_text(t, source_bytes) == enum_def.name);
        if !returns_enum {
            continue;
        }
        let mut returned_variants = HashSet::new();
        collect_returned_variants(
            fn_node,
            source_bytes,
            &known_variants,
            &mut returned_variants,
        );
        if returned_variants.len() >= 2 {
            if let Some(name) = extract_function_name(fn_node, source_bytes) {
                return Some((name, fn_node.start_position().row + 1));
            }
        }
    }
    None
}

fn collect_returned_variants(
    node: Node,
    source_bytes: &[u8],
    known_variants: &HashSet<String>,
    out: &mut HashSet<String>,
) {
    if node.kind() == "return_statement" {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if let Some(v) = extract_variant_ident(child, source_bytes, known_variants) {
                out.insert(v);
            }
        }
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_returned_variants(child, source_bytes, known_variants, out);
    }
}

/// Infer the primary initial/home variant for a table-driven enum state machine.
pub(crate) fn infer_initial_variant(
    enum_def: &EnumDefinition,
    tables: &[TransitionTable],
    c_source: &str,
) -> Option<String> {
    let is_sentinel = |v: &str| {
        let up = v.to_uppercase();
        up.contains("UNKNOWN") || up.contains("INVALID") || up.contains("NONE") || is_fault_state(v)
    };

    if let Some(zero_var) = find_zero_valued_variant(c_source, enum_def)
        .or_else(|| find_zero_valued_variant_in_header(enum_def))
    {
        if !is_sentinel(&zero_var) {
            return Some(zero_var);
        }
    }

    if let Some(v) = enum_def.variants.iter().find(|v| {
        let up = v.to_uppercase();
        !is_sentinel(v)
            && (up.contains("IDLE")
                || up.contains("INIT")
                || up.contains("READY")
                || up.ends_with("_0"))
    }) {
        return Some(v.clone());
    }

    for tbl in tables {
        if tbl.rows.len() == 1 && !is_sentinel(&tbl.rows[0].to) {
            return Some(tbl.rows[0].to.clone());
        }
    }

    enum_def
        .variants
        .iter()
        .find(|v| !is_sentinel(v))
        .or_else(|| enum_def.variants.first())
        .cloned()
}

fn find_zero_valued_variant_in_header(enum_def: &EnumDefinition) -> Option<String> {
    let src = fs::read_to_string(&enum_def.file_path).ok()?;
    find_zero_valued_variant(&src, enum_def)
}

fn find_zero_valued_variant(source: &str, enum_def: &EnumDefinition) -> Option<String> {
    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_c::language()).ok()?;
    let tree = parser.parse(source, None)?;
    let bytes = source.as_bytes();
    let known: HashSet<String> = enum_def.variants.iter().cloned().collect();
    let mut result = None;
    find_zero_enumerator_recursive(tree.root_node(), bytes, &known, &mut result);
    result
}

fn find_zero_enumerator_recursive(
    node: Node,
    source_bytes: &[u8],
    known_variants: &HashSet<String>,
    out: &mut Option<String>,
) {
    if out.is_some() {
        return;
    }
    if node.kind() == "enumerator" {
        if let (Some(name_node), Some(val_node)) = (
            node.child_by_field_name("name"),
            node.child_by_field_name("value"),
        ) {
            let name = node_text(name_node, source_bytes);
            let val = node_text(val_node, source_bytes);
            if known_variants.contains(&name) && val == "0" {
                *out = Some(name);
                return;
            }
        }
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        find_zero_enumerator_recursive(child, source_bytes, known_variants, out);
    }
}

/// Discover a table-driven state machine candidate in a C AST if present.
pub(crate) fn discover_table_driven_candidate(
    root: Node,
    source_bytes: &[u8],
    source_text: &str,
    file_path: &str,
    enum_def: &EnumDefinition,
) -> Option<StateMachineCandidate> {
    let tables = collect_transition_tables(root, source_bytes, enum_def);
    if tables.is_empty() {
        return None;
    }

    let (var_name, line) = find_state_query_function(root, source_bytes, enum_def)
        .unwrap_or_else(|| (tables[0].var_name.clone(), tables[0].line));
    let initial_value = infer_initial_variant(enum_def, &tables, source_text);

    Some(StateMachineCandidate {
        id: format!("{}_{}", enum_def.name, var_name),
        display_name: format!("{} ({})", enum_def.name, var_name),
        enum_def: enum_def.clone(),
        var: TrackedVariable {
            name: var_name,
            enum_type: enum_def.name.clone(),
            scope: VariableScope::Global,
            initial_value,
            file_path: file_path.to_string(),
            line,
        },
    })
}

/// Extract transitions and faults for a table-driven state machine candidate.
pub(crate) fn extract_table_driven_transitions(
    root: Node,
    source_bytes: &[u8],
    file_path: &Path,
    candidate: &StateMachineCandidate,
    transitions: &mut Vec<AppTransition>,
) {
    let tables = collect_transition_tables(root, source_bytes, &candidate.enum_def);
    if tables.is_empty() {
        return;
    }

    let src_dir = file_path.parent().unwrap_or_else(|| Path::new("."));
    let known_variants: HashSet<String> = candidate.enum_def.variants.iter().cloned().collect();
    let query_fn_name =
        find_state_query_function(root, source_bytes, &candidate.enum_def).map(|(n, _)| n);

    // 1. Identify which local functions reference each table and whether they guard against any states
    let mut fn_nodes = Vec::new();
    collect_functions(root, &mut fn_nodes);

    let mut fn_to_tables: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut fn_early_exit_states: HashMap<String, HashSet<String>> = HashMap::new();

    for fn_node in &fn_nodes {
        let Some(fn_name) = extract_function_name(*fn_node, source_bytes) else {
            continue;
        };
        let Some(body) = fn_node.child_by_field_name("body") else {
            continue;
        };

        let mut refs = HashSet::new();
        collect_referenced_identifiers(body, source_bytes, &mut refs);

        let mut matched_tables = Vec::new();
        for tbl in &tables {
            if refs.contains(&tbl.var_name) {
                matched_tables.push(tbl.var_name.clone());
            }
        }
        if !matched_tables.is_empty() {
            fn_to_tables.insert(fn_name.clone(), matched_tables);
            if let Some(ref qfn) = query_fn_name {
                let mut skipped = HashSet::new();
                collect_early_return_checked_variants(
                    body,
                    source_bytes,
                    qfn,
                    &known_variants,
                    &mut skipped,
                );
                if !skipped.is_empty() {
                    fn_early_exit_states.insert(fn_name, skipped);
                }
            }
        }
    }

    // 2. Resolve command table callers in sibling .c files (e.g. commands.c)
    let trigger_to_cmd = resolve_table_command_triggers(src_dir, file_path, &fn_to_tables);

    // 3. Emit operational transitions from each table
    for (trigger_fn, tbl_names) in &fn_to_tables {
        let label = trigger_to_cmd
            .get(trigger_fn)
            .map(|cmd| format!("CMD: {}", cmd))
            .unwrap_or_else(|| format!("{}()", trigger_fn));

        for tbl_name in tbl_names {
            let Some(tbl) = tables.iter().find(|t| &t.var_name == tbl_name) else {
                continue;
            };
            for row in &tbl.rows {
                push_unique_transition(
                    transitions,
                    AppTransition {
                        from: row.from.clone(),
                        to: row.to.clone(),
                        guard: label.clone(),
                        label: label.clone(),
                        is_fault: is_fault_state(&row.to),
                        transition_type: TransitionType::EventTriggered,
                        line: row.line,
                    },
                );
            }

            // If a single-target phase (like zero_phase -> STAGE_0) has an early-return check
            // only on specific states (e.g. if (alignment_stage() == STAGE_0) return true;),
            // every other non-fault state also transitions to that target.
            if tbl.rows.len() == 1 {
                if let Some(skipped) = fn_early_exit_states.get(trigger_fn) {
                    let target = &tbl.rows[0].to;
                    let line = tbl.rows[0].line;
                    for variant in &candidate.enum_def.variants {
                        if !is_fault_state(variant)
                            && !skipped.contains(variant)
                            && variant != target
                        {
                            push_unique_transition(
                                transitions,
                                AppTransition {
                                    from: variant.clone(),
                                    to: target.clone(),
                                    guard: label.clone(),
                                    label: label.clone(),
                                    is_fault: is_fault_state(target),
                                    transition_type: TransitionType::EventTriggered,
                                    line,
                                },
                            );
                        }
                    }
                }
            }
        }
    }

    // 4. Collect fault coordinator calls (e.g. fault_axis(i, "TIMEOUT"), system_fault("SKEW"))
    let has_local_fault = candidate
        .enum_def
        .variants
        .iter()
        .any(|v| is_fault_state(v));
    if !has_local_fault {
        let non_fault_states: Vec<String> = candidate
            .enum_def
            .variants
            .iter()
            .filter(|v| !is_fault_state(v))
            .cloned()
            .collect();

        let mut fault_calls = Vec::new();
        for fn_node in &fn_nodes {
            if let Some(body) = fn_node.child_by_field_name("body") {
                collect_literal_fault_calls(body, source_bytes, &mut fault_calls);
            }
        }

        for (callee, msg, line) in fault_calls {
            let guard = format!("{} ({})", callee, msg);
            for from_state in &non_fault_states {
                push_unique_transition(
                    transitions,
                    AppTransition {
                        from: from_state.clone(),
                        to: "SYSTEM FAULT".to_string(),
                        guard: guard.clone(),
                        label: msg.clone(),
                        is_fault: true,
                        transition_type: TransitionType::IndirectHelper {
                            helper_name: callee.clone(),
                            argument: Some(msg.clone()),
                        },
                        line,
                    },
                );
            }
        }
    }
}

fn push_unique_transition(transitions: &mut Vec<AppTransition>, tr: AppTransition) {
    if !transitions
        .iter()
        .any(|t| t.from == tr.from && t.to == tr.to && t.label == tr.label)
    {
        transitions.push(tr);
    }
}

fn collect_referenced_identifiers(node: Node, source_bytes: &[u8], out: &mut HashSet<String>) {
    if node.kind() == "identifier" {
        out.insert(node_text(node, source_bytes));
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_referenced_identifiers(child, source_bytes, out);
    }
}

fn collect_early_return_checked_variants(
    node: Node,
    source_bytes: &[u8],
    query_fn_name: &str,
    known_variants: &HashSet<String>,
    out: &mut HashSet<String>,
) {
    if node.kind() == "if_statement" {
        if let (Some(cond), Some(conseq)) = (
            node.child_by_field_name("condition"),
            node.child_by_field_name("consequence"),
        ) {
            if contains_return_statement(conseq) {
                extract_query_equality_variants(
                    cond,
                    source_bytes,
                    query_fn_name,
                    known_variants,
                    out,
                );
            }
        }
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_early_return_checked_variants(
            child,
            source_bytes,
            query_fn_name,
            known_variants,
            out,
        );
    }
}

fn contains_return_statement(node: Node) -> bool {
    if node.kind() == "return_statement" {
        return true;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if contains_return_statement(child) {
            return true;
        }
    }
    false
}

fn extract_query_equality_variants(
    cond: Node,
    source_bytes: &[u8],
    query_fn_name: &str,
    known_variants: &HashSet<String>,
    out: &mut HashSet<String>,
) {
    if cond.kind() == "binary_expression" {
        let op = cond
            .child_by_field_name("operator")
            .map(|n| node_text(n, source_bytes));
        if op.as_deref() == Some("==") {
            if let (Some(left), Some(right)) = (
                cond.child_by_field_name("left"),
                cond.child_by_field_name("right"),
            ) {
                let left_txt = clean_guard_text(&node_text(left, source_bytes));
                let right_txt = clean_guard_text(&node_text(right, source_bytes));
                let is_query_left = left_txt.starts_with(&format!("{}(", query_fn_name));
                let is_query_right = right_txt.starts_with(&format!("{}(", query_fn_name));
                if is_query_left {
                    if let Some(v) = extract_variant_ident(right, source_bytes, known_variants) {
                        out.insert(v);
                    }
                }
                if is_query_right {
                    if let Some(v) = extract_variant_ident(left, source_bytes, known_variants) {
                        out.insert(v);
                    }
                }
                if let Some(id) = extract_target_ident(left, source_bytes) {
                    if id == query_fn_name {
                        if let Some(v) = extract_variant_ident(right, source_bytes, known_variants)
                        {
                            out.insert(v);
                        }
                    }
                }
            }
        }
    }
    let mut cursor = cond.walk();
    for child in cond.children(&mut cursor) {
        extract_query_equality_variants(child, source_bytes, query_fn_name, known_variants, out);
    }
}

fn resolve_table_command_triggers(
    src_dir: &Path,
    file_path: &Path,
    fn_to_tables: &BTreeMap<String, Vec<String>>,
) -> HashMap<String, String> {
    let mut trigger_to_cmd = HashMap::new();
    let mut other_c_files = Vec::new();
    if let Ok(entries) = fs::read_dir(src_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() && p.extension().is_some_and(|ext| ext == "c") && p != file_path {
                other_c_files.push(p);
            }
        }
    }
    other_c_files.sort();

    let mut parser = Parser::new();
    if parser.set_language(&tree_sitter_c::language()).is_err() {
        return trigger_to_cmd;
    }

    let mut fn_to_command = HashMap::new();
    for c_path in &other_c_files {
        if let Ok(c_src) = fs::read_to_string(c_path) {
            if let Some(c_tree) = parser.parse(&c_src, None) {
                fn_to_command.extend(collect_command_table(c_tree.root_node(), c_src.as_bytes()));
            }
        }
    }

    for c_path in &other_c_files {
        if let Ok(c_src) = fs::read_to_string(c_path) {
            if let Some(c_tree) = parser.parse(&c_src, None) {
                let c_bytes = c_src.as_bytes();
                let mut fn_nodes = Vec::new();
                collect_functions(c_tree.root_node(), &mut fn_nodes);

                for fn_node in fn_nodes {
                    let Some(cmd_fn_name) = extract_function_name(fn_node, c_bytes) else {
                        continue;
                    };
                    let Some(cmd_name) = fn_to_command.get(&cmd_fn_name) else {
                        continue;
                    };
                    if let Some(body) = fn_node.child_by_field_name("body") {
                        collect_called_table_triggers(
                            body,
                            c_bytes,
                            cmd_name,
                            fn_to_tables,
                            &mut trigger_to_cmd,
                        );
                    }
                }
            }
        }
    }

    trigger_to_cmd
}

fn collect_called_table_triggers(
    node: Node,
    source_bytes: &[u8],
    cmd_name: &str,
    fn_to_tables: &BTreeMap<String, Vec<String>>,
    out: &mut HashMap<String, String>,
) {
    if node.kind() == "call_expression" {
        if let Some(fn_child) = node.child_by_field_name("function") {
            let callee = node_text(fn_child, source_bytes);
            if fn_to_tables.contains_key(&callee) {
                out.entry(callee).or_insert_with(|| cmd_name.to_string());
            }
        }
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_called_table_triggers(child, source_bytes, cmd_name, fn_to_tables, out);
    }
}

fn collect_literal_fault_calls(
    node: Node,
    source_bytes: &[u8],
    out: &mut Vec<(String, String, usize)>,
) {
    if node.kind() == "call_expression" {
        if let Some(fn_child) = node.child_by_field_name("function") {
            let callee = node_text(fn_child, source_bytes);
            if is_fault_coordinator_name(&callee) {
                if let Some(arg) = super::labels::extract_fault_argument_info(node, source_bytes) {
                    if arg.is_string_literal && !arg.text.is_empty() {
                        out.push((callee, arg.text, node.start_position().row + 1));
                    }
                }
            }
        }
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_literal_fault_calls(child, source_bytes, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::state_machine::model::TrackedVariable;

    #[test]
    fn test_table_driven_transitions_determinism_64_runs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let src_path = dir.path().join("motion.c");
        let cmd_path = dir.path().join("commands.c");

        let motion_src = r#"
typedef enum { STAGE_0 = 0, STAGE_1, STAGE_2, STAGE_3 } MotionStage;
typedef struct { MotionStage from; MotionStage to; } StepDef;
static const StepDef zeta_tbl[] = { { STAGE_2, STAGE_3 } };
static const StepDef alpha_tbl[] = { { STAGE_0, STAGE_1 } };
static const StepDef mid_tbl[] = { { STAGE_1, STAGE_2 } };
MotionStage motion_stage(void);
void fn_zeta(void) { (void)zeta_tbl; }
void fn_alpha(void) { (void)alpha_tbl; }
void fn_mid(void) { (void)mid_tbl; }
"#;
        let cmd_src = r#"
static void cmd_z(void) { fn_zeta(); }
static void cmd_a(void) { fn_alpha(); }
static void cmd_m(void) { fn_mid(); }
typedef struct { const char *name; void (*fn)(void); } Command;
static const Command commandTable[] = {
    { "ZETA", cmd_z },
    { "ALPHA", cmd_a },
    { "MID", cmd_m },
};
"#;
        fs::write(&src_path, motion_src).unwrap();
        fs::write(&cmd_path, cmd_src).unwrap();

        let candidate = StateMachineCandidate {
            id: "MotionStage_fn".to_string(),
            display_name: "MotionStage".to_string(),
            enum_def: EnumDefinition {
                name: "MotionStage".to_string(),
                variants: vec![
                    "STAGE_0".to_string(),
                    "STAGE_1".to_string(),
                    "STAGE_2".to_string(),
                    "STAGE_3".to_string(),
                ],
                file_path: src_path.to_string_lossy().to_string(),
                line: 2,
            },
            var: TrackedVariable {
                name: "motion_stage".to_string(),
                enum_type: "MotionStage".to_string(),
                scope: VariableScope::Global,
                initial_value: Some("STAGE_0".to_string()),
                file_path: src_path.to_string_lossy().to_string(),
                line: 7,
            },
        };

        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_c::language())
            .expect("c grammar");
        let tree = parser.parse(motion_src, None).expect("parse");

        let mut baseline = Vec::new();
        extract_table_driven_transitions(
            tree.root_node(),
            motion_src.as_bytes(),
            &src_path,
            &candidate,
            &mut baseline,
        );
        let baseline_labels: Vec<(String, String, String)> = baseline
            .iter()
            .map(|t| (t.from.clone(), t.to.clone(), t.label.clone()))
            .collect();
        // Sorted by trigger_fn: fn_alpha -> fn_mid -> fn_zeta
        assert_eq!(
            baseline_labels,
            vec![
                (
                    "STAGE_0".to_string(),
                    "STAGE_1".to_string(),
                    "CMD: ALPHA".to_string()
                ),
                (
                    "STAGE_1".to_string(),
                    "STAGE_2".to_string(),
                    "CMD: MID".to_string()
                ),
                (
                    "STAGE_2".to_string(),
                    "STAGE_3".to_string(),
                    "CMD: ZETA".to_string()
                ),
            ]
        );

        for run in 1..64 {
            let mut got = Vec::new();
            extract_table_driven_transitions(
                tree.root_node(),
                motion_src.as_bytes(),
                &src_path,
                &candidate,
                &mut got,
            );
            let labels: Vec<(String, String, String)> = got
                .iter()
                .map(|t| (t.from.clone(), t.to.clone(), t.label.clone()))
                .collect();
            assert_eq!(
                labels, baseline_labels,
                "Table-driven transitions drifted on run {run}"
            );
        }
    }
}
