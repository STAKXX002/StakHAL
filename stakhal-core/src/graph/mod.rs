pub mod builder;
pub mod hal_rules;
pub mod layout;
pub mod state_machine;
pub mod user_call_graph;

pub use builder::{build_call_graph, EdgeType, GraphEdge};
pub use hal_rules::{
    mapping_for_irq_handler, mappings_for_peripheral_prefix, HalIrqMapping, HAL_IRQ_MAPPINGS,
};
pub use layout::{compute_graph_bounds, compute_graph_layout, ChainHeaderLayout};
pub use state_machine::{
    build_state_machine_graph, compute_state_machine_layout, discover_state_machines_in_file,
    discover_state_machines_in_project, extract_state_machine_transitions, is_fault_state,
    AmbiguousTransition, AppStateMachine, AppTransition, EdgeLayout, EnumDefinition, LaneLayout,
    NodeLayout, StateMachineCandidate, StateMachineLayout, StateMachineLayoutError, StateNode,
    TrackedVariable, TransitionEdge, TransitionType, VariableScope,
};
pub use user_call_graph::{build_user_call_graph, UserCallEdge, UserFunction};
