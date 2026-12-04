use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IocProject {
    pub mcu_family: String,
    pub mcu_name: String, // e.g. "STM32F446RETx"
    pub pins: Vec<PinConfig>,
    pub peripherals: Vec<PeripheralConfig>,
    pub raw: HashMap<String, String>, // full unparsed key=value map
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PinConfig {
    pub pin: String,           // e.g. "PA2"
    pub signal: String,        // e.g. "USART2_TX"
    pub label: Option<String>, // e.g. "LD2" or "TMS"
    #[serde(default)]
    pub modules: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeripheralConfig {
    pub name: String,                        // e.g. "USART2"
    pub mode: Option<String>,                // e.g. "Asynchronous"
    pub parameters: HashMap<String, String>, // any "<Name>.<Param>" keys
}

#[derive(thiserror::Error, Debug)]
pub enum IocParseError {
    #[error("file not found: {0}")]
    FileNotFound(PathBuf),
    #[error("I/O error: {0}")]
    IoError(String),
    #[error("malformed line {0}: expected key=value, got '{1}'")]
    MalformedLine(usize, String),
    #[error("missing required key: {0}")]
    MissingRequiredKey(String),
}

const PERIPHERAL_PREFIXES: &[&str] = &[
    "USART", "UART", "SPI", "I2C", "TIM", "ADC", "DMA", "GPIO", "CAN", "USB", "RTC", "DAC", "CRC",
    "RNG", "I2S", "SAI", "FMC", "SDMMC", "SDIO", "IWDG", "WWDG",
];

fn is_pin_signal(key: &str) -> Option<(&str, &str)> {
    let (pin_part, attr) = key.split_once('.')?;
    if attr != "Signal" {
        return None;
    }
    let base_pin = pin_part.split('-').next()?;
    let bytes = base_pin.as_bytes();
    if bytes.len() < 3 || bytes[0] != b'P' {
        return None;
    }
    if !matches!(bytes[1], b'A'..=b'H') {
        return None;
    }
    if !bytes[2..].iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((base_pin, pin_part))
}

fn get_peripheral_and_param(key: &str) -> Option<(&str, &str)> {
    let (name, param) = key.split_once('.')?;
    if is_pin_signal(key).is_some() {
        return None;
    }
    for prefix in PERIPHERAL_PREFIXES {
        if name.starts_with(prefix) {
            return Some((name, param));
        }
    }
    None
}

pub fn parse_ioc(path: &Path) -> Result<IocProject, IocParseError> {
    let content = fs::read_to_string(path).map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => IocParseError::FileNotFound(path.to_path_buf()),
        _ => IocParseError::IoError(err.to_string()),
    })?;
    parse_ioc_str(&content)
}

pub fn parse_ioc_str(source: &str) -> Result<IocProject, IocParseError> {
    let mut raw = HashMap::new();
    let mut raw_pins = Vec::new();
    let mut peripherals_map: BTreeMap<String, PeripheralConfig> = BTreeMap::new();

    for (line_idx, line) in source.lines().enumerate() {
        let line_num = line_idx + 1;
        let trimmed = line.trim();

        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        let (key_part, val_part) = trimmed
            .split_once('=')
            .ok_or_else(|| IocParseError::MalformedLine(line_num, line.to_string()))?;

        let key = key_part.trim().to_string();
        let value = val_part.to_string();

        raw.insert(key.clone(), value.clone());

        if let Some((base_pin, full_name)) = is_pin_signal(&key) {
            raw_pins.push((
                PinConfig {
                    pin: base_pin.to_string(),
                    signal: value.clone(),
                    label: None,
                    modules: Vec::new(),
                },
                full_name.to_string(),
            ));
        } else if let Some((periph_name, param_name)) = get_peripheral_and_param(&key) {
            let entry = peripherals_map
                .entry(periph_name.to_string())
                .or_insert_with(|| PeripheralConfig {
                    name: periph_name.to_string(),
                    mode: None,
                    parameters: HashMap::new(),
                });

            if param_name == "Mode" {
                entry.mode = Some(value.clone());
            }
            entry
                .parameters
                .insert(param_name.to_string(), value.clone());
        }
    }

    let mut pins_with_keys = Vec::with_capacity(raw_pins.len());
    for (mut pin, full_name) in raw_pins {
        let label_key = format!("{}.GPIO_Label", full_name);
        let fallback_key = format!("{}.GPIO_Label", pin.pin);
        if let Some(lbl) = raw.get(&label_key).or_else(|| raw.get(&fallback_key)) {
            let trimmed_lbl = lbl.trim();
            if !trimmed_lbl.is_empty() {
                pin.label = Some(trimmed_lbl.to_string());
            }
        }
        pins_with_keys.push((pin, full_name));
    }

    for periph in peripherals_map.values_mut() {
        if periph.mode.is_none() {
            let prefix = format!("{}_", periph.name);
            for (pin, full_name) in &pins_with_keys {
                if pin.signal.starts_with(&prefix) {
                    let mode_key = format!("{}.Mode", full_name);
                    let fallback_key = format!("{}.Mode", pin.pin);
                    if let Some(mode) = raw.get(&mode_key).or_else(|| raw.get(&fallback_key)) {
                        let trimmed = mode.trim();
                        if !trimmed.is_empty() {
                            periph.mode = Some(trimmed.to_string());
                            break;
                        }
                    }
                }
            }
        }
    }

    let pins: Vec<PinConfig> = pins_with_keys.into_iter().map(|(p, _)| p).collect();

    let mcu_family = raw
        .get("Mcu.Family")
        .cloned()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| IocParseError::MissingRequiredKey("Mcu.Family".to_string()))?;

    let mcu_name = raw
        .get("Mcu.UserName")
        .or_else(|| raw.get("Mcu.Name"))
        .cloned()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| IocParseError::MissingRequiredKey("Mcu.UserName or Mcu.Name".to_string()))?;

    let peripherals = peripherals_map
        .into_values()
        .filter(|p| {
            if p.name == "GPIO" {
                !(p.parameters.len() == 1 && p.parameters.contains_key("groupedBy"))
            } else {
                true
            }
        })
        .collect();

    Ok(IocProject {
        mcu_family,
        mcu_name,
        pins,
        peripherals,
        raw,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const REALISTIC_IOC_FIXTURE: &str = r#"
# MicroXplorer Configuration settings - Do not modify
Mcu.Family=STM32F4
Mcu.IP0=NVIC
Mcu.IP1=RCC
Mcu.IP2=SYS
Mcu.IP3=USART2
Mcu.Name=STM32F446RETx
Mcu.UserName=STM32F446RETx
PA2.Signal=USART2_TX
PA3.Signal=USART2_RX
ProjectManager.CustomerFirmwarePackage=STM32Cube_FW_F4_V1.27.1
USART2.BaudRate=115200
USART2.IPParameters=VirtualMode,BaudRate
USART2.Mode=Asynchronous
USART2.VirtualMode=VM_ASYNC
"#;

    #[test]
    fn test_parse_well_formed_ioc() {
        let project = parse_ioc_str(REALISTIC_IOC_FIXTURE).unwrap();
        assert_eq!(project.mcu_family, "STM32F4");
        assert_eq!(project.mcu_name, "STM32F446RETx");

        assert_eq!(project.pins.len(), 2);
        let pa2 = project.pins.iter().find(|p| p.pin == "PA2").unwrap();
        assert_eq!(pa2.signal, "USART2_TX");

        let usart2 = project
            .peripherals
            .iter()
            .find(|p| p.name == "USART2")
            .unwrap();
        assert_eq!(usart2.mode, Some("Asynchronous".to_string()));
        assert_eq!(usart2.parameters.get("BaudRate").unwrap(), "115200");
        assert_eq!(
            usart2.parameters.get("IPParameters").unwrap(),
            "VirtualMode,BaudRate"
        );

        assert_eq!(
            project
                .raw
                .get("ProjectManager.CustomerFirmwarePackage")
                .unwrap(),
            "STM32Cube_FW_F4_V1.27.1"
        );
        assert_eq!(project.raw.get("PA2.Signal").unwrap(), "USART2_TX");
        assert_eq!(project.raw.get("Mcu.Family").unwrap(), "STM32F4");
    }

    #[test]
    fn test_malformed_line_no_equals() {
        let fixture = r#"
Mcu.Family=STM32F4
Mcu.UserName=STM32F446RETx
This is a malformed line with no equals sign
PA2.Signal=USART2_TX
"#;
        let res = parse_ioc_str(fixture);
        assert!(
            matches!(res, Err(IocParseError::MalformedLine(4, ref line)) if line.contains("This is a malformed line"))
        );
    }

    #[test]
    fn test_parse_gpio_label() {
        let fixture = r#"
Mcu.Family=STM32F4
Mcu.UserName=STM32F446RETx
PA5.Signal=GPIO_Output
PA5.GPIO_Label=LD2
PB3.Signal=GPIO_Output
"#;
        let project = parse_ioc_str(fixture).unwrap();
        let pa5 = project.pins.iter().find(|p| p.pin == "PA5").unwrap();
        assert_eq!(pa5.label, Some("LD2".to_string()));

        let pb3 = project.pins.iter().find(|p| p.pin == "PB3").unwrap();
        assert_eq!(pb3.label, None);
    }

    #[test]
    fn test_parse_pin_with_function_suffix() {
        let fixture = r#"
Mcu.Family=STM32F4
Mcu.UserName=STM32F446RETx
PA0-WKUP.Signal=GPIO_Output
PA0-WKUP.GPIO_Label=A1_STEP
PH0-OSC_IN.Signal=RCC_OSC_IN
PA5.Signal=GPIO_Output
PA5.GPIO_Label=LD2
"#;
        let project = parse_ioc_str(fixture).unwrap();
        assert_eq!(project.pins.len(), 3);

        let pa0 = project
            .pins
            .iter()
            .find(|p| p.pin == "PA0")
            .expect("PA0 not found");
        assert_eq!(pa0.label.as_deref(), Some("A1_STEP"));
        assert_eq!(pa0.signal, "GPIO_Output");

        let ph0 = project
            .pins
            .iter()
            .find(|p| p.pin == "PH0")
            .expect("PH0 not found");
        assert_eq!(ph0.label, None);
        assert_eq!(ph0.signal, "RCC_OSC_IN");

        let pa5 = project
            .pins
            .iter()
            .find(|p| p.pin == "PA5")
            .expect("PA5 not found");
        assert_eq!(pa5.label.as_deref(), Some("LD2"));
        assert_eq!(pa5.signal, "GPIO_Output");
    }

    #[test]
    fn test_iwdg_wwdg_peripherals() {
        let fixture = r#"
Mcu.Family=STM32F4
Mcu.UserName=STM32F446RETx
IWDG.IPParameters=Prescaler,Reload
IWDG.Prescaler=IWDG_PRESCALER_64
IWDG.Reload=999
WWDG.IPParameters=Prescaler
WWDG.Prescaler=8
"#;
        let project = parse_ioc_str(fixture).unwrap();
        assert_eq!(project.peripherals.len(), 2);
        let iwdg = project
            .peripherals
            .iter()
            .find(|p| p.name == "IWDG")
            .unwrap();
        assert_eq!(
            iwdg.parameters.get("Prescaler").unwrap(),
            "IWDG_PRESCALER_64"
        );
        assert_eq!(iwdg.parameters.get("Reload").unwrap(), "999");
        let wwdg = project
            .peripherals
            .iter()
            .find(|p| p.name == "WWDG")
            .unwrap();
        assert_eq!(wwdg.parameters.get("Prescaler").unwrap(), "8");
    }

    #[test]
    fn test_gpio_grouped_by_not_peripheral() {
        let fixture = r#"
Mcu.Family=STM32F4
Mcu.UserName=STM32F446RETx
GPIO.groupedBy=Group By Peripherals
"#;
        let project = parse_ioc_str(fixture).unwrap();
        assert!(project.peripherals.is_empty());
    }

    #[test]
    fn test_gpio_with_other_keys_treated_as_peripheral() {
        let fixture = r#"
Mcu.Family=STM32F4
Mcu.UserName=STM32F446RETx
GPIO.groupedBy=Group By Peripherals
GPIO.SomeOtherParam=value
"#;
        let project = parse_ioc_str(fixture).unwrap();
        assert_eq!(project.peripherals.len(), 1);
        assert_eq!(project.peripherals[0].name, "GPIO");
    }

    #[test]
    fn test_derive_peripheral_mode_from_pin_keys() {
        let fixture = r#"
Mcu.Family=STM32F4
Mcu.UserName=STM32F446RETx
USART2.IPParameters=BaudRate
USART2.BaudRate=115200
PA2.Signal=USART2_TX
PA2.Mode=Asynchronous
"#;
        let project = parse_ioc_str(fixture).unwrap();
        let usart2 = project
            .peripherals
            .iter()
            .find(|p| p.name == "USART2")
            .expect("USART2 not found");
        assert_eq!(usart2.mode.as_deref(), Some("Asynchronous"));
    }

    #[test]
    fn test_derive_peripheral_mode_does_not_overwrite_existing() {
        let fixture = r#"
Mcu.Family=STM32F4
Mcu.UserName=STM32F446RETx
USART2.IPParameters=BaudRate
USART2.Mode=Synchronous
USART2.BaudRate=115200
PA2.Signal=USART2_TX
PA2.Mode=Asynchronous
"#;
        let project = parse_ioc_str(fixture).unwrap();
        let usart2 = project
            .peripherals
            .iter()
            .find(|p| p.name == "USART2")
            .expect("USART2 not found");
        assert_eq!(usart2.mode.as_deref(), Some("Synchronous"));
    }

    #[test]
    fn test_ioc_peripheral_order_determinism_64_runs() {
        let fixture = r#"
Mcu.Family=STM32F4
Mcu.UserName=STM32F446RETx
Mcu.IP0=NVIC
Mcu.IP1=RCC
Mcu.IP2=SYS
Mcu.IP3=USART2
Mcu.IP4=TIM3
Mcu.IP5=IWDG
Mcu.IP6=GPIO
Mcu.IP7=ADC1
USART2.Mode=Asynchronous
TIM3.Prescaler=99
IWDG.Prescaler=64
ADC1.Resolution=12B
"#;
        let baseline: Vec<String> = parse_ioc_str(fixture)
            .unwrap()
            .peripherals
            .into_iter()
            .map(|p| p.name)
            .collect();
        let mut expected_sorted = baseline.clone();
        expected_sorted.sort();
        assert_eq!(baseline, expected_sorted);

        for run in 1..64 {
            let names: Vec<String> = parse_ioc_str(fixture)
                .unwrap()
                .peripherals
                .into_iter()
                .map(|p| p.name)
                .collect();
            assert_eq!(
                names, baseline,
                "Peripheral order drifted on run {run}: expected {baseline:?}, got {names:?}"
            );
        }
    }
}
