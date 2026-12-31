//! HunterCamp custom power-limit profiles and HNSDK tuning ranges.

use serde::{Deserialize, Serialize};

/// The ten CPU/GPU power-limit values accepted by `HNSDK_SetBasicOptimizeItems`.
///
/// Declaration order is both the SDK argument order and the serialized value-list order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum TuningParameter {
    CpuSinglePl1 = 0,
    CpuDualPl1 = 1,
    CpuSinglePl2 = 2,
    CpuTau = 3,
    CpuTcc = 4,
    GpuNvidiaDb = 5,
    GpuCpuMaxPower = 6,
    GpuMaxTgp = 7,
    GpuMaxTemperature = 8,
    GpuCpuWattage = 9,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TuningSection {
    Cpu,
    Gpu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TuningParameterMetadata {
    pub section: TuningSection,
    pub value_attribute: &'static str,
    pub range_attribute: &'static str,
    pub unit: &'static str,
    pub label_key: &'static str,
}

impl TuningParameter {
    pub const ALL: [TuningParameter; 10] = [
        Self::CpuSinglePl1,
        Self::CpuDualPl1,
        Self::CpuSinglePl2,
        Self::CpuTau,
        Self::CpuTcc,
        Self::GpuNvidiaDb,
        Self::GpuCpuMaxPower,
        Self::GpuMaxTgp,
        Self::GpuMaxTemperature,
        Self::GpuCpuWattage,
    ];

    /// The four CPU limits exposed by the granular HNSDK setters, in setter order.
    pub const CPU_PARAMETERS: [TuningParameter; 4] = [
        Self::CpuSinglePl1,
        Self::CpuSinglePl2,
        Self::CpuTau,
        Self::CpuTcc,
    ];

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn from_index(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::CpuSinglePl1 => "CpuSinglePl1",
            Self::CpuDualPl1 => "CpuDualPl1",
            Self::CpuSinglePl2 => "CpuSinglePl2",
            Self::CpuTau => "CpuTau",
            Self::CpuTcc => "CpuTcc",
            Self::GpuNvidiaDb => "GpuNvidiaDb",
            Self::GpuCpuMaxPower => "GpuCpuMaxPower",
            Self::GpuMaxTgp => "GpuMaxTgp",
            Self::GpuMaxTemperature => "GpuMaxTemperature",
            Self::GpuCpuWattage => "GpuCpuWattage",
        }
    }

    pub fn metadata(self) -> TuningParameterMetadata {
        match self {
            Self::CpuSinglePl1 => TuningParameterMetadata {
                section: TuningSection::Cpu,
                value_attribute: "SinglePL1",
                range_attribute: "SinglePL1Range",
                unit: "W",
                label_key: "cpuSinglePl1",
            },
            Self::CpuDualPl1 => TuningParameterMetadata {
                section: TuningSection::Cpu,
                value_attribute: "DoublePL1",
                range_attribute: "DoublePL1Range",
                unit: "W",
                label_key: "cpuDualPl1",
            },
            Self::CpuSinglePl2 => TuningParameterMetadata {
                section: TuningSection::Cpu,
                value_attribute: "SinglePL2",
                range_attribute: "SinglePL2Range",
                unit: "W",
                label_key: "cpuSinglePl2",
            },
            Self::CpuTau => TuningParameterMetadata {
                section: TuningSection::Cpu,
                value_attribute: "Tau",
                range_attribute: "TauRange",
                unit: "s",
                label_key: "cpuTau",
            },
            Self::CpuTcc => TuningParameterMetadata {
                section: TuningSection::Cpu,
                value_attribute: "TCC",
                range_attribute: "TCCRange",
                unit: "°C",
                label_key: "cpuTcc",
            },
            Self::GpuNvidiaDb => TuningParameterMetadata {
                section: TuningSection::Gpu,
                value_attribute: "NvidiaDB",
                range_attribute: "NvidiaDBRange",
                unit: "W",
                label_key: "gpuNvidiaDb",
            },
            Self::GpuCpuMaxPower => TuningParameterMetadata {
                section: TuningSection::Gpu,
                value_attribute: "CPUMaxPower",
                range_attribute: "CPUMaxPowerRange",
                unit: "W",
                label_key: "gpuCpuMaxPower",
            },
            Self::GpuMaxTgp => TuningParameterMetadata {
                section: TuningSection::Gpu,
                value_attribute: "MaxTGP",
                range_attribute: "MaxTGPRange",
                unit: "W",
                label_key: "gpuMaxTgp",
            },
            Self::GpuMaxTemperature => TuningParameterMetadata {
                section: TuningSection::Gpu,
                value_attribute: "MaxTemperature",
                range_attribute: "MaxTemperatureRange",
                unit: "°C",
                label_key: "gpuMaxTemperature",
            },
            Self::GpuCpuWattage => TuningParameterMetadata {
                section: TuningSection::Gpu,
                value_attribute: "CPUWattage",
                range_attribute: "CPUWattageRange",
                unit: "W",
                label_key: "gpuCpuWattage",
            },
        }
    }

    pub fn unit(self) -> &'static str {
        self.metadata().unit
    }

    pub fn label_key(self) -> &'static str {
        self.metadata().label_key
    }
}

/// Vendor range in the XML: `"min-max"` or `"min-max/step"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TuningRange {
    pub min: i32,
    pub max: i32,
    pub step: i32,
}

impl TuningRange {
    pub fn new(min: i32, max: i32, step: i32) -> Self {
        Self { min, max, step }
    }

    pub fn is_valid(self) -> bool {
        self.min <= self.max && self.step >= 1
    }

    /// Clamps into the range and snaps onto the vendor step grid measured from `min`.
    pub fn normalize(self, value: i32) -> i32 {
        let clamped = value.clamp(self.min, self.max);
        if self.step <= 1 {
            return clamped;
        }
        let steps = (((clamped - self.min) as f64) / (self.step as f64)).round() as i64;
        let mut snapped = self.min as i64 + steps * self.step as i64;
        if snapped > self.max as i64 {
            snapped -= self.step as i64;
        }
        if snapped < self.min as i64 {
            snapped = self.min as i64;
        }
        (snapped as i32).clamp(self.min, self.max)
    }

    pub fn parse(text: &str) -> Option<Self> {
        if text.trim().is_empty() {
            return None;
        }
        let mut step = 1;
        let mut body = text.trim();
        if let Some(slash) = body.find('/') {
            step = body[slash + 1..].trim().parse::<i32>().ok()?;
            body = &body[..slash];
        }
        let dash = body.find('-')?;
        if dash == 0 {
            return None;
        }
        let min = body[..dash].trim().parse::<i32>().ok()?;
        let max = body[dash + 1..].trim().parse::<i32>().ok()?;
        let range = Self {
            min,
            max,
            step: step.max(1),
        };
        range.is_valid().then_some(range)
    }
}

impl std::fmt::Display for TuningRange {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.step <= 1 {
            write!(formatter, "{}-{}", self.min, self.max)
        } else {
            write!(formatter, "{}-{}/{}", self.min, self.max, self.step)
        }
    }
}

/// The four CPU limits exposed by the granular HNSDK setters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuLimitValues {
    pub pl1: i32,
    pub pl2: i32,
    pub tau: i32,
    pub tcc: i32,
}

impl CpuLimitValues {
    pub fn new(pl1: i32, pl2: i32, tau: i32, tcc: i32) -> Self {
        Self { pl1, pl2, tau, tcc }
    }
}

/// Parameter ranges and defaults read from the installed `HunterCampCustomMode.xml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerformanceTuningProfile {
    ranges: [TuningRange; 10],
    defaults: [i32; 10],
    initial_values: [i32; 10],
}

impl PerformanceTuningProfile {
    pub fn range(&self, parameter: TuningParameter) -> TuningRange {
        self.ranges[parameter.index()]
    }

    pub fn defaults(&self) -> &[i32; 10] {
        &self.defaults
    }

    pub fn initial_values(&self) -> &[i32; 10] {
        &self.initial_values
    }

    pub fn normalize(&self, parameter: TuningParameter, value: i32) -> i32 {
        self.ranges[parameter.index()].normalize(value)
    }

    pub fn normalize_all(&self, values: &[i32]) -> [i32; 10] {
        let mut result = self.defaults;
        for index in 0..10 {
            let source = values.get(index).copied().unwrap_or(self.defaults[index]);
            result[index] = self.ranges[index].normalize(source);
        }
        result
    }

    pub fn serialize(values: &[i32]) -> String {
        values
            .iter()
            .map(i32::to_string)
            .collect::<Vec<_>>()
            .join(",")
    }

    pub fn default_cpu_limits(&self) -> CpuLimitValues {
        CpuLimitValues {
            pl1: self.defaults[TuningParameter::CpuSinglePl1.index()],
            pl2: self.defaults[TuningParameter::CpuSinglePl2.index()],
            tau: self.defaults[TuningParameter::CpuTau.index()],
            tcc: self.defaults[TuningParameter::CpuTcc.index()],
        }
    }

    pub fn initial_cpu_limits(&self) -> CpuLimitValues {
        CpuLimitValues {
            pl1: self.initial_values[TuningParameter::CpuSinglePl1.index()],
            pl2: self.initial_values[TuningParameter::CpuSinglePl2.index()],
            tau: self.initial_values[TuningParameter::CpuTau.index()],
            tcc: self.initial_values[TuningParameter::CpuTcc.index()],
        }
    }

    pub fn normalize_cpu_limits(&self, values: CpuLimitValues) -> CpuLimitValues {
        CpuLimitValues {
            pl1: self.ranges[TuningParameter::CpuSinglePl1.index()].normalize(values.pl1),
            pl2: self.ranges[TuningParameter::CpuSinglePl2.index()].normalize(values.pl2),
            tau: self.ranges[TuningParameter::CpuTau.index()].normalize(values.tau),
            tcc: self.ranges[TuningParameter::CpuTcc.index()].normalize(values.tcc),
        }
    }

    pub fn extract_cpu_limits(&self, values: &[i32]) -> CpuLimitValues {
        let at = |parameter: TuningParameter| {
            values
                .get(parameter.index())
                .copied()
                .unwrap_or(self.defaults[parameter.index()])
        };
        CpuLimitValues {
            pl1: at(TuningParameter::CpuSinglePl1),
            pl2: at(TuningParameter::CpuSinglePl2),
            tau: at(TuningParameter::CpuTau),
            tcc: at(TuningParameter::CpuTcc),
        }
    }

    pub fn expand_cpu_limits(&self, values: CpuLimitValues) -> [i32; 10] {
        let mut result = self.defaults;
        result[TuningParameter::CpuSinglePl1.index()] = values.pl1;
        result[TuningParameter::CpuSinglePl2.index()] = values.pl2;
        result[TuningParameter::CpuTau.index()] = values.tau;
        result[TuningParameter::CpuTcc.index()] = values.tcc;
        result
    }

    pub fn serialize_cpu_limits(values: CpuLimitValues) -> String {
        Self::serialize(&[values.pl1, values.pl2, values.tau, values.tcc])
    }

    pub fn try_parse_cpu_limits(&self, text: &str) -> Option<CpuLimitValues> {
        let parts: Vec<&str> = text.split(',').map(str::trim).collect();
        if parts.len() != 4 {
            return None;
        }
        let mut parsed = [0i32; 4];
        for (index, part) in parts.iter().enumerate() {
            parsed[index] = part.parse::<i32>().ok()?;
        }
        let candidate = CpuLimitValues {
            pl1: parsed[0],
            pl2: parsed[1],
            tau: parsed[2],
            tcc: parsed[3],
        };
        (self.normalize_cpu_limits(candidate) == candidate).then_some(candidate)
    }

    pub fn try_parse_cpu_values(&self, text: &str) -> Option<[i32; 10]> {
        self.try_parse_cpu_limits(text)
            .map(|limits| self.expand_cpu_limits(limits))
    }

    pub fn try_parse_values(&self, text: &str) -> Option<[i32; 10]> {
        let parts: Vec<&str> = text.split(',').map(str::trim).collect();
        if parts.len() != 10 {
            return None;
        }
        let mut parsed = [0i32; 10];
        for (index, part) in parts.iter().enumerate() {
            let value = part.parse::<i32>().ok()?;
            if value != self.ranges[index].normalize(value) {
                return None;
            }
            parsed[index] = value;
        }
        Some(parsed)
    }

    /// Parses the installed HunterCamp XML, selecting the enabled CPU/GPU block
    /// whose `Name` best matches the runtime GPU name (for example `5070Ti`
    /// or `5060/5070`). Returns `None` when the GPU cannot be matched to an
    /// enabled block instead of guessing a model-specific fallback.
    pub fn try_parse(xml: &str, gpu_name: Option<&str>) -> Option<Self> {
        let root = crate::xml::parse(xml).ok()?;
        let custom_default = root.child("CustomDefault")?;
        let cpu_default = select_gpu_block(custom_default.children_named("CPUBase"), gpu_name)?;
        let gpu_default = select_gpu_block(custom_default.children_named("GPUBase"), gpu_name)?;

        let mut ranges = [TuningRange {
            min: 0,
            max: 0,
            step: 1,
        }; 10];
        let mut defaults = [0i32; 10];
        for parameter in TuningParameter::ALL {
            let metadata = parameter.metadata();
            let element = match metadata.section {
                TuningSection::Cpu => cpu_default,
                TuningSection::Gpu => gpu_default,
            };
            let range = TuningRange::parse(element.attr(metadata.range_attribute)?)?;
            let default = element.attr(metadata.value_attribute)?.trim().parse::<i32>().ok()?;
            ranges[parameter.index()] = range;
            defaults[parameter.index()] = range.normalize(default);
        }

        let mut initial_values = defaults;
        if let Some(custom_state) = root.child("CustomState") {
            let cpu_state =
                select_named_block(custom_state.children_named("CPUBase"), cpu_default.attr("Name"));
            let gpu_state =
                select_named_block(custom_state.children_named("GPUBase"), gpu_default.attr("Name"));
            if let (Some(cpu_state), Some(gpu_state)) = (cpu_state, gpu_state) {
                for parameter in TuningParameter::ALL {
                    let metadata = parameter.metadata();
                    let element = match metadata.section {
                        TuningSection::Cpu => cpu_state,
                        TuningSection::Gpu => gpu_state,
                    };
                    if let Some(saved) = element
                        .attr(metadata.value_attribute)
                        .and_then(|value| value.trim().parse::<i32>().ok())
                    {
                        initial_values[parameter.index()] = ranges[parameter.index()].normalize(saved);
                    }
                }
            }
        }

        Some(Self {
            ranges,
            defaults,
            initial_values,
        })
    }

    /// Reads `EVGAPrecision` and `VideoMemoryOverclocking` from `<CustomDefault><GPUAdvanced>`.
    pub fn try_read_gpu_overclock_defaults(xml: &str) -> Option<(i32, i32)> {
        let root = crate::xml::parse(xml).ok()?;
        let advanced = root.child("CustomDefault")?.child("GPUAdvanced")?;
        let core = advanced.attr("EVGAPrecision")?.trim().parse::<i32>().ok()?;
        let memory = advanced
            .attr("VideoMemoryOverclocking")?
            .trim()
            .parse::<i32>()
            .ok()?;
        Some((core, memory))
    }

    /// Whether `<GPUAdvanced>` enables overclocking (`IsEnable` and
    /// `Overclocking` both not false). `None` when the block is absent.
    pub fn try_read_gpu_overclock_enabled(xml: &str) -> Option<bool> {
        let root = crate::xml::parse(xml).ok()?;
        let advanced = root.child("CustomDefault")?.child("GPUAdvanced")?;
        let flag = |name: &str| {
            advanced
                .attr(name)
                .map(|value| !value.trim().eq_ignore_ascii_case("false"))
                .unwrap_or(true)
        };
        Some(flag("IsEnable") && flag("Overclocking"))
    }

    /// Defaults with fallback to the vendor values (150 / 300 MHz) when XML is absent or invalid.
    pub fn gpu_overclock_defaults(xml: Option<&str>) -> crate::performance::GpuOverclockOffsets {
        let parsed = xml.and_then(Self::try_read_gpu_overclock_defaults);
        match parsed {
            Some((core, memory)) => {
                crate::performance::gpu_overclock_defaults_from_xml_values(Some(core), Some(memory))
            }
            None => crate::performance::GpuOverclockOffsets::default(),
        }
    }
}

/// Basic tuning support requires NVWA mode-list bit 11 and Hunter/custom bit 4.
pub fn has_basic_tuning_support(support_mode: i32) -> bool {
    ((support_mode >> 11) & 1) == 1 && ((support_mode >> 4) & 1) == 1
}

/// Alias matching the C# method name.
pub fn supports_basic_tuning(support_mode: i32) -> bool {
    has_basic_tuning_support(support_mode)
}

fn normalized_gpu_text(text: &str) -> String {
    text.chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .map(|ch| ch.to_ascii_lowercase())
        .collect()
}

/// Scores a block name such as `5060/5070` or `5070Ti` against the runtime
/// adapter name; the longest matching token wins so `5070Ti` is preferred over
/// a broader `5070` token on a 5070 Ti machine.
fn gpu_block_match_score(block_name: &str, gpu_name: &str) -> usize {
    let gpu = normalized_gpu_text(gpu_name);
    if gpu.is_empty() {
        return 0;
    }
    block_name
        .split('/')
        .map(normalized_gpu_text)
        .filter(|token| !token.is_empty() && gpu.contains(token.as_str()))
        .map(|token| token.len())
        .max()
        .unwrap_or(0)
}

fn select_gpu_block<'a>(
    blocks: impl Iterator<Item = &'a crate::xml::XmlElement>,
    gpu_name: Option<&str>,
) -> Option<&'a crate::xml::XmlElement> {
    let enabled: Vec<&crate::xml::XmlElement> = blocks
        .filter(|element| {
            element
                .attr("IsEnable")
                .map(|value| !value.trim().eq_ignore_ascii_case("false"))
                .unwrap_or(true)
        })
        .collect();
    if enabled.is_empty() {
        return None;
    }
    if let Some(gpu_name) = gpu_name.filter(|name| !name.trim().is_empty()) {
        let mut best: Option<(usize, &crate::xml::XmlElement)> = None;
        for block in &enabled {
            let score = block
                .attr("Name")
                .map(|name| gpu_block_match_score(name, gpu_name))
                .unwrap_or(0);
            if score > 0 && best.map(|(top, _)| score > top).unwrap_or(true) {
                best = Some((score, *block));
            }
        }
        if let Some((_, block)) = best {
            return Some(block);
        }
    }
    if enabled.len() == 1 {
        Some(enabled[0])
    } else {
        None
    }
}

fn select_named_block<'a>(
    blocks: impl Iterator<Item = &'a crate::xml::XmlElement>,
    name: Option<&str>,
) -> Option<&'a crate::xml::XmlElement> {
    let list: Vec<&crate::xml::XmlElement> = blocks.collect();
    let first = *list.first()?;
    if let Some(name) = name.filter(|name| !name.is_empty()) {
        if let Some(found) = list.iter().copied().find(|element| {
            element
                .attr("Name")
                .is_some_and(|candidate| candidate.eq_ignore_ascii_case(name))
        }) {
            return Some(found);
        }
    }
    Some(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<HunterCamp AppVersion="33">
  <CustomDefault Name="自定义">
    <CPUBase Name="5070Ti" IsEnable="true" SinglePL1="160" SinglePL1Range="50-170" DoublePL1="125" DoublePL1Range="40-135" Tau="56" TauRange="20-160" SinglePL2="210" SinglePL2Range="60-210" TCC="104" TCCRange="85-105" />
    <CPUBase Name="5060/5070" IsEnable="true" SinglePL1="155" SinglePL1Range="50-160" DoublePL1="125" DoublePL1Range="40-135" Tau="56" TauRange="20-160" SinglePL2="210" SinglePL2Range="60-210" TCC="104" TCCRange="85-105" />
    <GPUBase Name="5070Ti" IsEnable="true" NvidiaDB="25" NvidiaDBRange="0-25/5" CPUMaxPower="0" CPUMaxPowerRange="0-25/5" MaxTGP="115" MaxTGPRange="60-115" MaxTemperature="87" MaxTemperatureRange="75-87" CPUWattage="150" CPUWattageRange="30-160" />
    <GPUBase Name="5060/5070" IsEnable="true" NvidiaDB="15" NvidiaDBRange="0-15/5" CPUMaxPower="0" CPUMaxPowerRange="0-15/5" MaxTGP="100" MaxTGPRange="60-100" MaxTemperature="87" MaxTemperatureRange="75-87" CPUWattage="140" CPUWattageRange="30-140" />
    <GPUAdvanced IsEnable="true" Overclocking="true" EVGAPrecision="150" VideoMemoryOverclocking="300" VFP="false" />
  </CustomDefault>
  <CustomState Name="自定义">
    <CPUBase Name="5070Ti" SinglePL1="150" />
    <CPUBase Name="5060/5070" SinglePL1="140" DoublePL1="120" Tau="55" SinglePL2="190" TCC="100" />
    <GPUBase Name="5070Ti" NvidiaDB="20" />
    <GPUBase Name="5060/5070" NvidiaDB="10" CPUMaxPower="5" MaxTGP="90" MaxTemperature="80" CPUWattage="120" />
  </CustomState>
</HunterCamp>"#;

    #[test]
    fn range_parse_and_normalize() {
        let plain = TuningRange::parse("50-160").unwrap();
        assert_eq!(plain, TuningRange::new(50, 160, 1));
        assert!(plain.is_valid());
        assert_eq!(plain.normalize(170), 160);
        assert_eq!(plain.normalize(72), 72);

        let stepped = TuningRange::parse(" 0-15/5 ").unwrap();
        assert_eq!(stepped, TuningRange::new(0, 15, 5));
        assert_eq!(stepped.normalize(-5), 0);
        assert_eq!(stepped.normalize(12), 10);
        assert_eq!(stepped.normalize(15), 15);
        assert_eq!(stepped.normalize(13), 15);

        assert!(TuningRange::parse("15-0").is_none());
        assert!(TuningRange::parse("").is_none());
        assert!(TuningRange::parse("60-").is_none());
        assert!(TuningRange::parse("-5-10").is_none());
        assert!(TuningRange::parse("10-20/x").is_none());
        let zero_step = TuningRange::parse("10-20/0").unwrap();
        assert_eq!(zero_step.step, 1);
        assert_eq!(zero_step.to_string(), "10-20");
        assert_eq!(stepped.to_string(), "0-15/5");
    }

    #[test]
    fn metadata_and_support_mask() {
        assert_eq!(TuningParameter::ALL.len(), 10);
        assert_eq!(TuningParameter::CpuDualPl1.index(), 1);
        assert_eq!(TuningParameter::from_index(9), Some(TuningParameter::GpuCpuWattage));
        assert_eq!(TuningParameter::from_index(10), None);
        assert_eq!(TuningParameter::CpuTcc.unit(), "°C");
        assert_eq!(TuningParameter::GpuNvidiaDb.label_key(), "gpuNvidiaDb");

        assert!(!has_basic_tuning_support(0));
        assert!(!has_basic_tuning_support(0x800));
        assert!(!has_basic_tuning_support(0x10));
        assert!(has_basic_tuning_support(0x810));
        assert!(supports_basic_tuning(0x810));
        assert!(has_basic_tuning_support(0xFFFF));
    }

    #[test]
    fn profile_parses_both_gpu_blocks() {
        let profile = PerformanceTuningProfile::try_parse(XML, Some("NVIDIA GeForce RTX 5060 Laptop GPU")).unwrap();
        assert_eq!(profile.range(TuningParameter::CpuSinglePl1).max, 160);
        assert_eq!(profile.range(TuningParameter::GpuNvidiaDb).step, 5);
        assert_eq!(profile.defaults()[TuningParameter::CpuSinglePl1.index()], 155);
        assert_eq!(profile.initial_values()[TuningParameter::CpuSinglePl1.index()], 140);
        assert_eq!(profile.initial_values()[TuningParameter::GpuNvidiaDb.index()], 10);
        assert_eq!(profile.initial_values()[TuningParameter::GpuMaxTgp.index()], 90);

        let profile_ti = PerformanceTuningProfile::try_parse(XML, Some("NVIDIA GeForce RTX 5070 Ti Laptop GPU")).unwrap();
        assert_eq!(profile_ti.defaults()[TuningParameter::CpuSinglePl1.index()], 160);
        assert_eq!(profile_ti.initial_values()[TuningParameter::CpuSinglePl1.index()], 150);
        assert_eq!(profile_ti.defaults()[TuningParameter::GpuCpuWattage.index()], 150);

        let serialized = PerformanceTuningProfile::serialize(profile_ti.defaults());
        let parsed = profile_ti.try_parse_values(&serialized).unwrap();
        assert_eq!(&parsed, profile_ti.defaults());
        assert!(profile_ti
            .try_parse_values("150,125,210,56,104,30,0,100,87,140")
            .is_none());
        assert!(profile
            .try_parse_values("155,125,210,56,104,15,0,100,87,140")
            .is_some());
        assert!(profile
            .try_parse_values("155,125,210,56,104,12,0,100,87,140")
            .is_none());
        assert!(profile.try_parse_values("155,125").is_none());
        assert!(profile.try_parse_values("155,125,210,56,104,15,0,100,87,x").is_none());

        let normalized = profile.normalize_all(&[155, 125, 210, 56, 104, 12, 99, 100, 87, 140]);
        assert_eq!(normalized[TuningParameter::GpuNvidiaDb.index()], 10);
        assert_eq!(normalized[TuningParameter::GpuCpuMaxPower.index()], 15);
        let short = profile.normalize_all(&[100, 0]);
        assert_eq!(short[TuningParameter::CpuSinglePl1.index()], 100);
        assert_eq!(short[TuningParameter::CpuSinglePl2.index()], 210);
    }

    #[test]
    fn profile_cpu_limits_round_trip() {
        let profile = PerformanceTuningProfile::try_parse(XML, Some("RTX 5060")).unwrap();
        let limits = profile.try_parse_cpu_limits("155,210,56,104").unwrap();
        assert_eq!(PerformanceTuningProfile::serialize_cpu_limits(limits), "155,210,56,104");
        assert_eq!(
            profile.default_cpu_limits(),
            CpuLimitValues::new(155, 210, 56, 104)
        );
        let full = profile.try_parse_cpu_values("155,210,56,104").unwrap();
        assert_eq!(full[TuningParameter::CpuSinglePl1.index()], 155);
        assert_eq!(full[TuningParameter::CpuSinglePl2.index()], 210);
        assert_eq!(full[TuningParameter::CpuDualPl1.index()], 125);
        assert_eq!(full[TuningParameter::GpuNvidiaDb.index()], 15);
        assert!(profile.try_parse_cpu_limits("155,210,56,84").is_none());
        assert!(profile.try_parse_cpu_limits("155,210,56").is_none());

        let clamped = profile.normalize_cpu_limits(CpuLimitValues::new(999, 0, 0, 200));
        assert_eq!(clamped, CpuLimitValues::new(160, 60, 20, 105));
        assert_eq!(
            profile.extract_cpu_limits(&full),
            CpuLimitValues::new(155, 210, 56, 104)
        );
    }

    #[test]
    fn profile_handles_errors_and_selection_fallbacks() {
        assert!(PerformanceTuningProfile::try_parse("not xml", None).is_none());
        assert!(PerformanceTuningProfile::try_parse("<HunterCamp/>", None).is_none());
        assert!(PerformanceTuningProfile::try_parse(
            "<HunterCamp><CustomDefault><CPUBase Name=\"x\" /></CustomDefault></HunterCamp>",
            Some("RTX 5060")
        )
        .is_none());

        // A single enabled block is used even when the adapter name differs.
        let xml = r#"<HunterCamp>
          <CustomDefault>
            <CPUBase Name="Only" SinglePL1="100" SinglePL1Range="50-150" DoublePL1="100" DoublePL1Range="50-150" Tau="28" TauRange="10-100" SinglePL2="150" SinglePL2Range="50-200" TCC="95" TCCRange="80-100" />
            <GPUBase Name="Only" NvidiaDB="10" NvidiaDBRange="0-20/5" CPUMaxPower="0" CPUMaxPowerRange="0-20/5" MaxTGP="100" MaxTGPRange="60-120" MaxTemperature="85" MaxTemperatureRange="70-90" CPUWattage="120" CPUWattageRange="30-150" />
          </CustomDefault>
        </HunterCamp>"#;
        assert!(PerformanceTuningProfile::try_parse(xml, None).is_some());
        let profile_ti = PerformanceTuningProfile::try_parse(xml, Some("RTX 5060")).unwrap();
        assert_eq!(profile_ti.defaults()[TuningParameter::CpuSinglePl1.index()], 100);
        assert_eq!(profile_ti.initial_values(), profile_ti.defaults());

        let with_state = xml.replace(
            "</HunterCamp>",
            r#"<CustomState><CPUBase Name="Other" SinglePL1="120" /><GPUBase Name="Other" NvidiaDB="5" /></CustomState></HunterCamp>"#,
        );
        let profile_state = PerformanceTuningProfile::try_parse(&with_state, Some("RTX 5060")).unwrap();
        assert_eq!(profile_state.initial_values()[TuningParameter::CpuSinglePl1.index()], 120);
        assert_eq!(profile_state.initial_values()[TuningParameter::GpuNvidiaDb.index()], 5);

        // Two enabled blocks without a matching adapter name fail closed
        // instead of guessing a model-specific block.
        assert!(PerformanceTuningProfile::try_parse(XML, None).is_none());
        assert!(PerformanceTuningProfile::try_parse(XML, Some("Intel Arc Graphics")).is_none());
        assert!(PerformanceTuningProfile::try_parse(XML, Some("RTX 5070 Ti")).is_some());

        // Disabled blocks are skipped even when their name matches.
        let disabled = XML.replace(
            "<CPUBase Name=\"5060/5070\" IsEnable=\"true\"",
            "<CPUBase Name=\"5060/5070\" IsEnable=\"false\"",
        );
        let fallback = PerformanceTuningProfile::try_parse(&disabled, Some("RTX 5060")).unwrap();
        assert_eq!(fallback.defaults()[TuningParameter::CpuSinglePl1.index()], 160);
        assert!(PerformanceTuningProfile::try_parse(&disabled, None).is_none());

        assert!(PerformanceTuningProfile::try_read_gpu_overclock_defaults(XML).is_some());
        assert_eq!(
            PerformanceTuningProfile::try_read_gpu_overclock_defaults(XML),
            Some((150, 300))
        );
        assert_eq!(
            PerformanceTuningProfile::try_read_gpu_overclock_defaults("<HunterCamp/>"),
            None
        );
        let bad_xml = XML.replace("EVGAPrecision=\"150\"", "EVGAPrecision=\"abc\"");
        assert_eq!(
            PerformanceTuningProfile::try_read_gpu_overclock_defaults(&bad_xml),
            None
        );
        assert_eq!(
            PerformanceTuningProfile::gpu_overclock_defaults(Some(XML)),
            crate::performance::GpuOverclockOffsets::new(150, 300)
        );
        assert_eq!(
            PerformanceTuningProfile::gpu_overclock_defaults(Some(&bad_xml)),
            crate::performance::GpuOverclockOffsets::default()
        );
        assert_eq!(
            PerformanceTuningProfile::gpu_overclock_defaults(None),
            crate::performance::GpuOverclockOffsets::default()
        );
    }
}
