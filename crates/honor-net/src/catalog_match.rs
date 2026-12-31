//! HONOR support-catalog identity matching.
//!
//! Ports the guarded matching rules from upstream v3.3.0 without adding a regex
//! dependency: templates (`BRN-HXXB`), placeholders (`MRA-XXX`), concrete board
//! codes, CPU platform/tier/model conflicts, model years and component-spec
//! exclusion all stay pure so they can be unit-tested offline.

use std::collections::BTreeSet;

use crate::drivers::{MachineIdentity, SupportProduct};

pub fn normalize_identity(value: &str) -> String {
    value
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .map(|ch| ch.to_ascii_uppercase())
        .collect()
}

pub fn processor_identity_tokens(value: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for raw in value.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '-')) {
        let trimmed = raw.trim_matches('-');
        if trimmed.len() < 4 {
            continue;
        }
        let bytes = trimmed.as_bytes();
        if !bytes.first().is_some_and(u8::is_ascii_alphanumeric)
            || !bytes.last().is_some_and(u8::is_ascii_alphanumeric)
        {
            continue;
        }
        // \b[A-Za-z0-9]*\d[A-Za-z0-9-]{2,}\b: a digit with at least two allowed chars after it.
        if !(0..bytes.len()).any(|index| bytes[index].is_ascii_digit() && index + 3 <= bytes.len()) {
            continue;
        }
        let normalized = normalize_identity(trimmed);
        if normalized.len() >= 4
            && normalized.chars().any(|ch| ch.is_ascii_alphabetic())
            && normalized.chars().any(|ch| ch.is_ascii_digit())
            && !tokens.contains(&normalized)
        {
            tokens.push(normalized);
        }
    }
    tokens
}

fn is_alnum_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
}

fn boundary_before(bytes: &[u8], index: usize) -> bool {
    index == 0 || !is_alnum_byte(bytes[index - 1])
}

fn boundary_after(bytes: &[u8], end: usize) -> bool {
    end >= bytes.len() || !is_alnum_byte(bytes[end])
}

fn boundary_after_no_hyphen(bytes: &[u8], end: usize) -> bool {
    end >= bytes.len() || (!is_alnum_byte(bytes[end]) && bytes[end] != b'-')
}

fn boundary_before_no_hyphen(bytes: &[u8], index: usize) -> bool {
    index == 0 || (!is_alnum_byte(bytes[index - 1]) && bytes[index - 1] != b'-')
}

fn matches_ascii_ci(bytes: &[u8], start: usize, word: &str) -> bool {
    let word = word.as_bytes();
    start + word.len() <= bytes.len()
        && bytes[start..start + word.len()].eq_ignore_ascii_case(word)
}

fn contains_ascii_word_ci(text: &str, word: &str) -> bool {
    let bytes = text.as_bytes();
    let len = word.len();
    if len == 0 || bytes.len() < len {
        return false;
    }
    (0..=bytes.len() - len).any(|index| {
        matches_ascii_ci(bytes, index, word)
            && boundary_before(bytes, index)
            && boundary_after(bytes, index + len)
    })
}

fn contains_x_qualifier(text: &str, qualifier: &str) -> bool {
    let bytes = text.as_bytes();
    let qualifier_len = qualifier.len();
    for index in 0..bytes.len() {
        if !bytes[index].eq_ignore_ascii_case(&b'x') || !boundary_before(bytes, index) {
            continue;
        }
        let mut cursor = index + 1;
        let whitespace_start = cursor;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor == whitespace_start {
            continue;
        }
        if matches_ascii_ci(bytes, cursor, qualifier)
            && boundary_after(bytes, cursor + qualifier_len)
        {
            return true;
        }
    }
    false
}

fn contains_x1_cpu(text: &str) -> bool {
    let bytes = text.as_bytes();
    for index in 0..bytes.len() {
        if index + 3 <= bytes.len()
            && matches_ascii_ci(bytes, index, "x1e")
            && boundary_before(bytes, index)
            && boundary_after(bytes, index + 3)
        {
            return true;
        }
        if index + 3 <= bytes.len()
            && matches_ascii_ci(bytes, index, "x1p")
            && boundary_before(bytes, index)
            && boundary_after(bytes, index + 3)
        {
            return true;
        }
        if index + 4 <= bytes.len()
            && matches_ascii_ci(bytes, index, "x1e")
            && boundary_before(bytes, index)
            && bytes[index + 3] == b'-'
            && boundary_after(bytes, index + 4)
        {
            return true;
        }
    }
    false
}

/// CPU tier tokens (`R5`/`R7`, `I5`/`I7`, `U5`/`U7`, `XE`/`XP`).
pub fn extract_processor_tiers(text: &str) -> BTreeSet<String> {
    let bytes = text.as_bytes();
    let mut tiers = BTreeSet::new();
    for index in 0..bytes.len() {
        // AMD: Ryzen 5 / 7 / 9
        if matches_ascii_ci(bytes, index, "ryzen") && boundary_before(bytes, index) {
            let mut cursor = index + 5;
            if cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
                while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
                    cursor += 1;
                }
                if cursor < bytes.len()
                    && matches!(bytes[cursor], b'3' | b'5' | b'7' | b'9')
                    && boundary_after(bytes, cursor + 1)
                {
                    tiers.insert(format!("R{}", bytes[cursor] as char));
                }
            }
        }
        // AMD: R5/R7/R9 standalone, or immediately after a 20xx model year.
        if bytes[index].eq_ignore_ascii_case(&b'r')
            && index + 1 < bytes.len()
            && matches!(bytes[index + 1], b'3' | b'5' | b'7' | b'9')
            && boundary_after(bytes, index + 2)
        {
            let standalone = boundary_before(bytes, index);
            let after_year = index >= 4
                && bytes[index - 4..index].iter().all(u8::is_ascii_digit)
                && &bytes[index - 4..index - 2] == b"20"
                && (index == 4 || !bytes[index - 5].is_ascii_digit());
            if standalone || after_year {
                tiers.insert(format!("R{}", bytes[index + 1] as char));
            }
        }
        // Intel Core: i5/i7/i9
        if bytes[index].eq_ignore_ascii_case(&b'i')
            && index + 1 < bytes.len()
            && matches!(bytes[index + 1], b'3' | b'5' | b'7' | b'9')
            && boundary_before(bytes, index)
            && boundary_after(bytes, index + 2)
        {
            tiers.insert(format!("I{}", bytes[index + 1] as char));
        }
        // Intel Ultra: Ultra 5/7/9 (optionally without a space)
        if matches_ascii_ci(bytes, index, "ultra")
            && boundary_before(bytes, index)
            && boundary_after(bytes, index + 5)
        {
            let mut cursor = index + 5;
            while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            if cursor < bytes.len()
                && matches!(bytes[cursor], b'5' | b'7' | b'9')
                && boundary_after(bytes, cursor + 1)
            {
                tiers.insert(format!("U{}", bytes[cursor] as char));
            }
        }
    }
    if contains_x_qualifier(text, "elite") || contains_x1_cpu(text) {
        tiers.insert("XE".to_string());
    }
    if contains_x_qualifier(text, "plus") {
        tiers.insert("XP".to_string());
    }
    tiers
}

/// CPU platform tokens (`Intel`, `Amd`, `Snapdragon`).
pub fn extract_processor_platforms(text: &str) -> BTreeSet<String> {
    let mut platforms = BTreeSet::new();
    let tiers = extract_processor_tiers(text);
    if contains_ascii_word_ci(text, "snapdragon")
        || contains_ascii_word_ci(text, "qualcomm")
        || contains_x_qualifier(text, "elite")
        || contains_x_qualifier(text, "plus")
        || contains_x1_cpu(text)
        || tiers.iter().any(|tier| tier == "XE" || tier == "XP")
    {
        platforms.insert("Snapdragon".to_string());
    }
    if contains_ascii_word_ci(text, "amd") || tiers.iter().any(|tier| tier.starts_with('R')) {
        platforms.insert("Amd".to_string());
    }
    if contains_ascii_word_ci(text, "intel")
        || tiers
            .iter()
            .any(|tier| tier.starts_with('I') || tier.starts_with('U'))
    {
        platforms.insert("Intel".to_string());
    }
    platforms
}

/// Model years `2020..=2039` not embedded inside a longer token.
pub fn extract_model_years(text: &str) -> BTreeSet<i32> {
    let bytes = text.as_bytes();
    let mut years = BTreeSet::new();
    for index in 0..bytes.len() {
        if index + 4 > bytes.len() {
            break;
        }
        if !bytes[index].is_ascii_digit() {
            continue;
        }
        if !boundary_before_no_hyphen(bytes, index) || !boundary_after_no_hyphen(bytes, index + 4) {
            continue;
        }
        if bytes[index] == b'2'
            && bytes[index + 1] == b'0'
            && matches!(bytes[index + 2], b'2' | b'3')
            && bytes[index + 3].is_ascii_digit()
        {
            if let Ok(year) = std::str::from_utf8(&bytes[index..index + 4])
                .unwrap_or("")
                .parse::<i32>()
            {
                years.insert(year);
            }
        }
    }
    years
}

/// Parses generic chassis templates such as `BRN-HXXB` into `(family, series)`.
pub fn extract_template_model_prefix(identifier: &str) -> Option<(String, String)> {
    let trimmed = identifier.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() != 7 && bytes.len() != 8 {
        return None;
    }
    if !bytes[0..3].iter().all(u8::is_ascii_alphabetic)
        || bytes[3] != b'-'
        || !bytes[4].is_ascii_alphabetic()
        || bytes[4].eq_ignore_ascii_case(&b'x')
        || !bytes[5].eq_ignore_ascii_case(&b'x')
        || !bytes[6].eq_ignore_ascii_case(&b'x')
    {
        return None;
    }
    if bytes.len() == 8 && !bytes[7].is_ascii_alphabetic() {
        return None;
    }
    Some((
        String::from_utf8_lossy(&bytes[0..3]).to_ascii_uppercase(),
        (bytes[4] as char).to_ascii_uppercase().to_string(),
    ))
}

/// Finds an unverified generic placeholder such as `MRA-XXX` inside text.
pub fn extract_unverified_placeholder_code(identifier: &str) -> Option<String> {
    let bytes = identifier.trim().as_bytes();
    for index in 0..bytes.len() {
        if index + 7 > bytes.len() {
            break;
        }
        if !boundary_before_no_hyphen(bytes, index)
            || !bytes[index..index + 3].iter().all(u8::is_ascii_alphabetic)
            || bytes[index + 3] != b'-'
            || !bytes[index + 4..index + 7].iter().all(|byte| byte.eq_ignore_ascii_case(&b'x'))
        {
            continue;
        }
        let mut end = index + 7;
        if end < bytes.len() && bytes[end].is_ascii_alphabetic() {
            end += 1;
        }
        if !boundary_after_no_hyphen(bytes, end) {
            continue;
        }
        let family = String::from_utf8_lossy(&bytes[index..index + 3]).to_ascii_uppercase();
        let suffix = String::from_utf8_lossy(&bytes[index + 4..end]).to_ascii_uppercase();
        return Some(format!("{family}-{suffix}"));
    }
    None
}

fn is_component_spec(token: &str) -> bool {
    let upper = token.to_ascii_uppercase();
    if let Some(rest) = upper.strip_prefix("RTX-").or_else(|| upper.strip_prefix("GTX-")) {
        let digits = rest.strip_suffix("TI").or_else(|| rest.strip_suffix('S')).unwrap_or(rest);
        return (3..=4).contains(&digits.len()) && digits.bytes().all(|byte| byte.is_ascii_digit());
    }
    if let Some(rest) = upper.strip_prefix("FHD-") {
        let digits = rest.strip_suffix("HZ").unwrap_or(rest);
        return (2..=3).contains(&digits.len()) && digits.bytes().all(|byte| byte.is_ascii_digit());
    }
    if let Some(rest) = upper.strip_prefix("PCI-") {
        return rest.len() == 1
            && matches!(rest.as_bytes()[0], b'1'..=b'7');
    }
    false
}

fn is_non_board_prefix(prefix: &str) -> bool {
    matches!(
        prefix.to_ascii_uppercase().as_str(),
        "USB" | "WIN" | "DDR" | "SSD" | "CPU" | "GPU" | "AMD" | "HDR" | "SDR" | "IPS"
            | "LED" | "NFC" | "FPS" | "PRO" | "MAX"
    )
}

/// Concrete hardware board codes in free text, excluding templates, placeholders,
/// component specifications and generic non-board prefixes.
pub fn extract_concrete_board_codes(text: &str) -> BTreeSet<String> {
    let bytes = text.as_bytes();
    let mut codes = BTreeSet::new();
    for index in 0..bytes.len() {
        if index + 5 > bytes.len() {
            break;
        }
        if !boundary_before_no_hyphen(bytes, index)
            || !bytes[index..index + 3].iter().all(u8::is_ascii_alphabetic)
            || bytes[index + 3] != b'-'
        {
            continue;
        }
        let start = index + 4;
        let mut end = start;
        while end < bytes.len()
            && end - start < 6
            && bytes[end].is_ascii_alphanumeric()
        {
            end += 1;
        }
        if end == start || !boundary_after_no_hyphen(bytes, end) {
            continue;
        }
        let token = &text[index..end];
        let prefix = &token[..3];
        let suffix = &token[4..];
        if is_non_board_prefix(prefix) || is_component_spec(token) {
            continue;
        }
        if extract_template_model_prefix(token).is_some()
            || extract_unverified_placeholder_code(token).is_some()
        {
            continue;
        }
        if suffix.len() == 1 || suffix.bytes().any(|byte| byte.is_ascii_digit()) {
            codes.insert(format!(
                "{}-{}",
                prefix.to_ascii_uppercase(),
                suffix.to_ascii_uppercase()
            ));
        }
    }
    codes
}

/// Case-insensitive token match bounded by non-alphanumeric characters, with
/// optional `-` separators between identifier parts.
pub fn contains_exact_hardware_code(description: &str, identifier: &str) -> bool {
    let identifier = identifier.trim();
    if identifier.len() < 4 || description.is_empty() {
        return false;
    }
    let parts: Vec<&str> = identifier.split('-').filter(|part| !part.is_empty()).collect();
    if parts.is_empty() {
        return false;
    }
    let bytes = description.as_bytes();
    for start in 0..bytes.len() {
        if !boundary_before(bytes, start) {
            continue;
        }
        let mut cursor = start;
        let mut matched = true;
        for (index, part) in parts.iter().enumerate() {
            if index > 0 && cursor < bytes.len() && bytes[cursor] == b'-' {
                cursor += 1;
            }
            if !matches_ascii_ci(bytes, cursor, part) {
                matched = false;
                break;
            }
            cursor += part.len();
        }
        if matched && boundary_after(bytes, cursor) {
            return true;
        }
    }
    false
}

/// Concrete chassis codes matching one of the machine template prefixes.
pub fn extract_template_model_codes(
    description: &str,
    prefixes: &[(String, String)],
) -> BTreeSet<String> {
    let bytes = description.as_bytes();
    let mut codes = BTreeSet::new();
    for (family, series) in prefixes {
        if family.is_empty() || series.is_empty() {
            continue;
        }
        let family_bytes = family.as_bytes();
        let series_byte = series.as_bytes()[0];
        for index in 0..bytes.len() {
            if index + family_bytes.len() >= bytes.len() {
                break;
            }
            if !boundary_before(bytes, index)
                || !matches_ascii_ci(bytes, index, family)
            {
                continue;
            }
            let mut cursor = index + family_bytes.len();
            if cursor < bytes.len() && bytes[cursor] == b'-' {
                cursor += 1;
            }
            if cursor >= bytes.len()
                || !bytes[cursor].eq_ignore_ascii_case(&series_byte)
            {
                continue;
            }
            cursor += 1;
            let digits_start = cursor;
            let mut digit_count = 0usize;
            while cursor < bytes.len() && bytes[cursor].is_ascii_digit() && digit_count < 3 {
                digit_count += 1;
                cursor += 1;
            }
            let chosen = if digit_count >= 3 && boundary_after(bytes, digits_start + 3) {
                Some(3usize)
            } else if digit_count >= 2 && boundary_after(bytes, digits_start + 2) {
                Some(2usize)
            } else {
                None
            };
            if let Some(length) = chosen {
                let digits = String::from_utf8_lossy(&bytes[digits_start..digits_start + length]);
                codes.insert(format!(
                    "{}-{}{}",
                    family.to_ascii_uppercase(),
                    series.to_ascii_uppercase(),
                    digits.to_ascii_uppercase()
                ));
            }
        }
    }
    codes
}

/// Intel/AMD CPU-shaped model tokens used to reject conflicting catalog rows.
fn extract_processor_models(text: &str) -> BTreeSet<String> {
    let bytes = text.as_bytes();
    let mut models = BTreeSet::new();
    for index in 0..bytes.len() {
        if !boundary_before(bytes, index) {
            continue;
        }
        // X1E-80-100 / X1P-...
        if index + 4 <= bytes.len()
            && (matches_ascii_ci(bytes, index, "x1e") || matches_ascii_ci(bytes, index, "x1p"))
        {
            let mut cursor = index + 3;
            if cursor < bytes.len() && bytes[cursor] == b'-' {
                cursor += 1;
            }
            let first_start = cursor;
            while cursor < bytes.len() && bytes[cursor].is_ascii_digit() && cursor - first_start < 3 {
                cursor += 1;
            }
            let first_len = cursor - first_start;
            if matches!(first_len, 2 | 3) {
                if cursor < bytes.len() && bytes[cursor] == b'-' {
                    cursor += 1;
                    let second_start = cursor;
                    while cursor < bytes.len()
                        && bytes[cursor].is_ascii_digit()
                        && cursor - second_start < 3
                    {
                        cursor += 1;
                    }
                    if cursor - second_start == 3 && boundary_after(bytes, cursor) {
                        models.insert(normalized_ascii(&bytes[index..cursor]));
                    }
                } else if boundary_after(bytes, cursor) {
                    models.insert(normalized_ascii(&bytes[index..cursor]));
                }
            }
        }
        // 1[23]\d{2}P
        if index + 5 <= bytes.len()
            && bytes[index] == b'1'
            && matches!(bytes[index + 1], b'2' | b'3')
            && bytes[index + 2].is_ascii_digit()
            && bytes[index + 3].is_ascii_digit()
            && bytes[index + 4].eq_ignore_ascii_case(&b'p')
            && boundary_after(bytes, index + 5)
        {
            models.insert(normalized_ascii(&bytes[index..index + 5]));
        }
        // \d{3,5}(?:HX|HS|HK|H|U|V|Y|G\d|HQ)
        if bytes[index].is_ascii_digit() {
            let mut digits_end = index;
            while digits_end < bytes.len()
                && bytes[digits_end].is_ascii_digit()
                && digits_end - index < 5
            {
                digits_end += 1;
            }
            let digits_len = digits_end - index;
            if digits_len >= 3 && (digits_len < 5 || digits_end == bytes.len() || !bytes[digits_end].is_ascii_digit()) {
                if let Some(suffix_len) = cpu_suffix_len(&bytes[digits_end..]) {
                    let end = digits_end + suffix_len;
                    if boundary_after(bytes, end) {
                        models.insert(normalized_ascii(&bytes[index..end]));
                    }
                }
            }
        }
    }
    models
}

fn cpu_suffix_len(rest: &[u8]) -> Option<usize> {
    for suffix in [
        b"HX".as_slice(),
        b"HS".as_slice(),
        b"HK".as_slice(),
        b"HQ".as_slice(),
        b"H".as_slice(),
        b"U".as_slice(),
        b"V".as_slice(),
        b"Y".as_slice(),
    ] {
        if rest.len() >= suffix.len() && rest[..suffix.len()].eq_ignore_ascii_case(suffix) {
            return Some(suffix.len());
        }
    }
    if rest.len() >= 2
        && rest[0].eq_ignore_ascii_case(&b'g')
        && rest[1].is_ascii_digit()
    {
        return Some(2);
    }
    None
}

fn normalized_ascii(bytes: &[u8]) -> String {
    bytes
        .iter()
        .filter(|byte| **byte != b'-')
        .map(|byte| byte.to_ascii_uppercase() as char)
        .collect()
}

fn has_processor_conflict(processor: &str, description: &str) -> bool {
    let tiers = extract_processor_tiers(processor);
    let offered_tiers = extract_processor_tiers(description);
    if !tiers.is_empty() && !offered_tiers.is_empty() && tiers.is_disjoint(&offered_tiers) {
        return true;
    }
    let models = extract_processor_models(processor);
    if models.is_empty() {
        return false;
    }
    let offered_models = extract_processor_models(description);
    !offered_models.is_empty() && offered_models.is_disjoint(&models)
}

fn mentions_memory(description: &str, memory_gb: i32) -> bool {
    if memory_gb <= 0 {
        return false;
    }
    let needle = memory_gb.to_string();
    let lowercase = description.to_ascii_lowercase();
    let bytes = lowercase.as_bytes();
    let mut start = 0usize;
    while let Some(offset) = lowercase[start..].find(&needle) {
        let position = start + offset;
        let end = position + needle.len();
        let before_ok = position == 0 || !is_alnum_byte(bytes[position - 1]);
        if before_ok {
            let mut after = end;
            while after < bytes.len() && bytes[after].is_ascii_whitespace() {
                after += 1;
            }
            if after + 2 <= bytes.len()
                && &bytes[after..after + 2] == b"gb"
                && (after + 2 == bytes.len() || !is_alnum_byte(bytes[after + 2]))
            {
                return true;
            }
        }
        start = end;
    }
    false
}

fn machine_identifiers(machine: &MachineIdentity) -> Vec<&str> {
    let mut identifiers: Vec<&str> = machine
        .identifiers
        .iter()
        .map(String::as_str)
        .collect();
    identifiers.push(machine.device_name.as_str());
    identifiers
}

fn score_product_internal(
    product: &SupportProduct,
    machine: &MachineIdentity,
    machine_platforms: &BTreeSet<String>,
    machine_years: &BTreeSet<i32>,
    machine_boards: &BTreeSet<String>,
) -> i32 {
    let product_platforms = extract_processor_platforms(&product.description);
    if !machine_platforms.is_empty()
        && !product_platforms.is_empty()
        && machine_platforms.is_disjoint(&product_platforms)
    {
        return 0;
    }
    let product_years = extract_model_years(&product.description);
    if !machine_years.is_empty()
        && !product_years.is_empty()
        && machine_years.is_disjoint(&product_years)
    {
        return 0;
    }
    if has_processor_conflict(&machine.processor_name, &product.description) {
        return 0;
    }
    let product_boards = extract_concrete_board_codes(&product.description);
    if !machine_boards.is_empty()
        && !product_boards.is_empty()
        && machine_boards.is_disjoint(&product_boards)
    {
        return 0;
    }
    let product_text = normalize_identity(&product.description);
    let mut score = 0i32;
    for identifier in &machine.identifiers {
        let normalized = normalize_identity(identifier);
        if normalized.len() < 4 || is_component_spec(identifier.trim()) {
            continue;
        }
        let hardware_code = !identifier.chars().any(char::is_whitespace)
            && (identifier.contains('-') || identifier.chars().any(|ch| ch.is_ascii_digit()));
        let matched = if hardware_code {
            contains_exact_hardware_code(&product.description, identifier)
        } else {
            product_text.contains(&normalized)
        };
        if matched {
            score = score.max((if hardware_code { 100 } else { 70 }) + normalized.len().min(20) as i32);
        }
    }
    if score < 70 {
        return 0;
    }
    for token in processor_identity_tokens(&machine.processor_name) {
        if product_text.contains(&token) {
            score += 30;
        }
    }
    if mentions_memory(&product.description, machine.memory_gb) {
        score += 5;
    }
    score
}

/// Compatibility wrapper for the product score used by older callers/tests.
pub fn score_product(product: &SupportProduct, machine: &MachineIdentity) -> i32 {
    let ids = machine_identifiers(machine);
    let machine_platforms = extract_processor_platforms(&machine.processor_name);
    let machine_years = extract_model_years(&ids.join(" "));
    let machine_boards = extract_concrete_board_codes(&ids.join(" "));
    score_product_internal(
        product,
        machine,
        &machine_platforms,
        &machine_years,
        &machine_boards,
    )
}

/// Verified shortcut for the development machine (MagicBook Pro 14 2026 Ultra X7-358H).
pub fn known_support_offerings(machine: &MachineIdentity) -> Vec<String> {
    let mut identifiers: BTreeSet<String> = machine
        .identifiers
        .iter()
        .map(|value| normalize_identity(value))
        .collect();
    identifiers.insert(normalize_identity(&machine.device_name));
    let matches_machine = identifiers.contains("ZQCP") || identifiers.contains("ZHUQUEC");
    if matches_machine
        && processor_identity_tokens(&machine.processor_name)
            .iter()
            .any(|token| token == "358H")
    {
        vec!["OFFE00461151".to_string()]
    } else {
        Vec::new()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupportMatchDiagnosis {
    pub offerings: Vec<String>,
    pub ambiguous: bool,
    pub basis: String,
    pub reason: Option<String>,
}

impl SupportMatchDiagnosis {
    fn empty(basis: &str, reason: Option<String>) -> Self {
        Self {
            offerings: Vec::new(),
            ambiguous: false,
            basis: basis.to_string(),
            reason,
        }
    }
}

fn distinct_offerings(top: &[(&SupportProduct, i32, Option<&BTreeSet<String>>)]) -> Vec<String> {
    let mut offerings: Vec<String> = Vec::new();
    for (product, _, _) in top {
        let code = product.offering_code.trim();
        if !code.is_empty()
            && !offerings
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(code))
        {
            offerings.push(code.to_string());
        }
    }
    offerings
}

fn find_tie_conflict_reason(tied: &[&SupportProduct]) -> Option<String> {
    let platforms: Vec<String> = tied
        .iter()
        .map(|product| extract_processor_platforms(&product.description))
        .filter(|set| !set.is_empty())
        .map(|set| set.into_iter().collect::<Vec<_>>().join(","))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if platforms.len() > 1 {
        return Some(format!("conflicting CPU platforms: {}", platforms.join(" vs ")));
    }
    let years: Vec<String> = tied
        .iter()
        .map(|product| extract_model_years(&product.description))
        .filter(|set| !set.is_empty())
        .map(|set| {
            set.into_iter()
                .map(|year| year.to_string())
                .collect::<Vec<_>>()
                .join(",")
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if years.len() > 1 {
        return Some(format!("conflicting model years: {}", years.join(" vs ")));
    }
    let tiers: Vec<String> = tied
        .iter()
        .map(|product| extract_processor_tiers(&product.description))
        .filter(|set| !set.is_empty())
        .map(|set| set.into_iter().collect::<Vec<_>>().join(","))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if tiers.len() > 1 {
        return Some(format!("conflicting CPU tiers: {}", tiers.join(" vs ")));
    }
    None
}

/// Evaluates support offerings with full diagnostics.
pub fn evaluate_support_match(
    products: &[SupportProduct],
    machine: &MachineIdentity,
) -> SupportMatchDiagnosis {
    let ids = machine_identifiers(machine);
    let machine_platforms = extract_processor_platforms(&machine.processor_name);
    let machine_years = extract_model_years(&ids.join(" "));
    let known = known_support_offerings(machine);
    if !known.is_empty() {
        return SupportMatchDiagnosis {
            offerings: known,
            ambiguous: false,
            basis: "KnownOffering".to_string(),
            reason: None,
        };
    }

    let joined = ids.join(" ");
    let placeholder = ids
        .iter()
        .find_map(|identifier| extract_unverified_placeholder_code(identifier));
    let mut boards = extract_concrete_board_codes(&joined);
    let mut products_owned: Vec<SupportProduct> = Vec::new();
    if let Some(placeholder) = &placeholder {
        // Marketing names, processor and memory cannot establish a board identity.
        let family = format!("{}-", placeholder.chars().take(3).collect::<String>());
        boards.retain(|code| code.to_ascii_uppercase().starts_with(&family.to_ascii_uppercase()));
        if boards.is_empty() {
            return SupportMatchDiagnosis::empty(
                "UnverifiedPlaceholder",
                Some(format!(
                    "generic placeholder {placeholder} has no verified catalog template"
                )),
            );
        }
        products_owned = products
            .iter()
            .filter(|product| {
                boards
                    .iter()
                    .any(|board| contains_exact_hardware_code(&product.description, board))
            })
            .cloned()
            .collect();
    }
    let product_slice: &[SupportProduct] = if placeholder.is_some() {
        &products_owned
    } else {
        products
    };

    let mut scored: Vec<(&SupportProduct, i32)> = product_slice
        .iter()
        .map(|product| {
            (
                product,
                score_product_internal(
                    product,
                    machine,
                    &machine_platforms,
                    &machine_years,
                    &boards,
                ),
            )
        })
        .filter(|(_, score)| *score >= 100)
        .collect();
    scored.sort_by(|left, right| right.1.cmp(&left.1));
    if scored.is_empty() {
        return evaluate_template_match(product_slice, machine, &machine_platforms, &machine_years);
    }
    let best_score = scored[0].1;
    let top: Vec<(&SupportProduct, i32, Option<&BTreeSet<String>>)> = scored
        .iter()
        .filter(|(_, score)| *score == best_score)
        .map(|(product, score)| (*product, *score, None))
        .collect();
    let best_offerings = distinct_offerings(&top);
    if best_offerings.len() > 1 {
        let tied: Vec<&SupportProduct> = top.iter().map(|(product, _, _)| *product).collect();
        if let Some(conflict) = find_tie_conflict_reason(&tied) {
            return SupportMatchDiagnosis {
                offerings: Vec::new(),
                ambiguous: true,
                basis: "Ambiguous".to_string(),
                reason: Some(conflict),
            };
        }
        if best_score < 130 {
            let template = evaluate_template_match(
                product_slice,
                machine,
                &machine_platforms,
                &machine_years,
            );
            if !template.offerings.is_empty() || template.ambiguous {
                return template;
            }
            if !processor_identity_tokens(&machine.processor_name).is_empty() {
                return SupportMatchDiagnosis {
                    offerings: Vec::new(),
                    ambiguous: true,
                    basis: "Ambiguous".to_string(),
                    reason: Some(
                        "multiple offerings tied without an exact CPU token match".to_string(),
                    ),
                };
            }
        }
    }
    let exact = !boards.is_empty()
        && top.iter().all(|(product, _, _)| {
            boards
                .iter()
                .any(|board| contains_exact_hardware_code(&product.description, board))
        });
    SupportMatchDiagnosis {
        offerings: best_offerings,
        ambiguous: false,
        basis: if exact {
            "ExactHardwareCode".to_string()
        } else {
            "IdentifierMatch".to_string()
        },
        reason: None,
    }
}

fn evaluate_template_match(
    products: &[SupportProduct],
    machine: &MachineIdentity,
    machine_platforms: &BTreeSet<String>,
    machine_years: &BTreeSet<i32>,
) -> SupportMatchDiagnosis {
    let mut prefixes: Vec<(String, String)> = Vec::new();
    for identifier in &machine.identifiers {
        if let Some(prefix) = extract_template_model_prefix(identifier) {
            if !prefixes.contains(&prefix) {
                prefixes.push(prefix);
            }
        }
    }
    if prefixes.is_empty() {
        return SupportMatchDiagnosis::empty("NoMatch", None);
    }
    let cpu_tiers = extract_processor_tiers(&machine.processor_name);
    if cpu_tiers.is_empty() {
        return SupportMatchDiagnosis::empty(
            "MissingCpuTier",
            Some("CPU tier unknown for template fallback".to_string()),
        );
    }
    let cpu_tokens = processor_identity_tokens(&machine.processor_name);
    let mut candidates: Vec<(&SupportProduct, i32, BTreeSet<String>)> = Vec::new();
    for product in products {
        let concrete_codes = extract_template_model_codes(&product.description, &prefixes);
        if concrete_codes.is_empty() {
            continue;
        }
        let product_platforms = extract_processor_platforms(&product.description);
        if !machine_platforms.is_empty()
            && !product_platforms.is_empty()
            && machine_platforms.is_disjoint(&product_platforms)
        {
            continue;
        }
        let product_years = extract_model_years(&product.description);
        if !machine_years.is_empty()
            && !product_years.is_empty()
            && machine_years.is_disjoint(&product_years)
        {
            continue;
        }
        if has_processor_conflict(&machine.processor_name, &product.description) {
            continue;
        }
        let product_tiers = extract_processor_tiers(&product.description);
        if product_tiers.is_empty() || product_tiers != cpu_tiers {
            continue;
        }
        let normalized_product = normalize_identity(&product.description);
        let mut score = 100;
        for token in &cpu_tokens {
            if normalized_product.contains(token) {
                score += 30;
            }
        }
        if mentions_memory(&product.description, machine.memory_gb) {
            score += 5;
        }
        candidates.push((product, score, concrete_codes));
    }
    if candidates.is_empty() {
        return SupportMatchDiagnosis::empty("NoMatch", None);
    }
    let best_score = candidates.iter().map(|(_, score, _)| *score).max().unwrap_or(0);
    let top: Vec<(&SupportProduct, i32, Option<&BTreeSet<String>>)> = candidates
        .iter()
        .filter(|(_, score, _)| *score == best_score)
        .map(|(product, score, codes)| (*product, *score, Some(codes)))
        .collect();
    let best_offerings = distinct_offerings(&top);
    if best_offerings.len() > 1 {
        let tied: Vec<&SupportProduct> = top.iter().map(|(product, _, _)| *product).collect();
        if let Some(conflict) = find_tie_conflict_reason(&tied) {
            return SupportMatchDiagnosis {
                offerings: Vec::new(),
                ambiguous: true,
                basis: "Ambiguous".to_string(),
                reason: Some(conflict),
            };
        }
        if best_score < 130 {
            let mut concrete_models: BTreeSet<String> = BTreeSet::new();
            for (_, _, codes) in &top {
                if let Some(codes) = codes {
                    for code in codes.iter() {
                        concrete_models.insert(code.to_ascii_uppercase());
                    }
                }
            }
            if concrete_models.len() > 1 {
                return SupportMatchDiagnosis {
                    offerings: Vec::new(),
                    ambiguous: true,
                    basis: "Ambiguous".to_string(),
                    reason: Some(format!(
                        "multiple concrete board codes tied: {}",
                        concrete_models.into_iter().collect::<Vec<_>>().join(", ")
                    )),
                };
            }
        }
    }
    SupportMatchDiagnosis {
        offerings: best_offerings,
        ambiguous: false,
        basis: "VerifiedTemplate".to_string(),
        reason: None,
    }
}

/// Compatibility wrapper returning only offering codes.
pub fn select_support_offerings(
    products: &[SupportProduct],
    machine: &MachineIdentity,
) -> Vec<String> {
    evaluate_support_match(products, machine).offerings
}

/// Template-only fallback used by tests/diagnostics.
pub fn match_template_offerings(
    products: &[SupportProduct],
    machine: &MachineIdentity,
) -> (Vec<String>, bool) {
    let ids = machine_identifiers(machine);
    let machine_platforms = extract_processor_platforms(&machine.processor_name);
    let machine_years = extract_model_years(&ids.join(" "));
    let diagnosis = evaluate_template_match(products, machine, &machine_platforms, &machine_years);
    (diagnosis.offerings, diagnosis.ambiguous)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn product(code: &str, description: &str) -> SupportProduct {
        SupportProduct {
            offering_code: code.to_string(),
            description: description.to_string(),
        }
    }

    fn machine(
        device_name: &str,
        processor: &str,
        memory_gb: i32,
        identifiers: &[&str],
    ) -> MachineIdentity {
        MachineIdentity {
            device_name: device_name.to_string(),
            c_version: "C233".to_string(),
            processor_name: processor.to_string(),
            memory_gb,
            identifiers: identifiers.iter().map(|value| value.to_string()).collect(),
        }
    }

    #[test]
    fn template_prefix_and_processor_tiers() {
        assert_eq!(
            extract_template_model_prefix("BRN-HXXB"),
            Some(("BRN".to_string(), "H".to_string()))
        );
        assert!(extract_template_model_prefix("BRN-HXXB-PCB").is_none());
        assert!(extract_template_model_prefix("ZQC-P").is_none());
        assert!(extract_template_model_prefix("MRA-XXX").is_none());

        assert!(extract_processor_tiers("AMD Ryzen 5 7640HS w/ Radeon 760M Graphics")
            .contains("R5"));
        let zh = extract_processor_tiers(
            "荣耀笔记本 X16 锐龙版 2024R5集显 16GB+512GB (BRN-H56) Born-H5651",
        );
        assert!(zh.contains("R5"));
        assert!(extract_processor_tiers("荣耀MagicBook X 16 Pro 锐龙版 2023 集显 R7 16GB+512GB (BRN-H76)")
            .contains("R7"));
        assert!(extract_processor_tiers("Model R56").is_empty());
        assert!(extract_processor_tiers("16GB DDR5 1R5").is_empty());
        assert!(extract_model_years("Windows 11 2024H2").is_empty());
        assert!(extract_model_years("HONOR MagicBook Art 14 2024").contains(&2024));
    }

    #[test]
    fn concrete_board_codes_exclude_component_specs() {
        for spec in ["RTX-4060", "gtx-1650", "RTX-4070Ti", "FHD-120", "PCI-4"] {
            let codes = extract_concrete_board_codes(&format!("MRA-W5651 {spec}"));
            assert_eq!(codes, BTreeSet::from(["MRA-W5651".to_string()]));
        }
        assert!(extract_concrete_board_codes("RTX-W5651").contains("RTX-W5651"));
        assert!(!contains_exact_hardware_code("MRA-W56510", "MRA-W5651"));
        assert!(contains_exact_hardware_code("MRA-W5651", "MRA-W5651"));
    }

    #[test]
    fn mra_boundaries_placeholders_and_platforms() {
        let catalog = vec![
            product("OFFE_MRA_U5_24", "HONOR MagicBook Art 14 2024 MRA-W5651 Intel Core Ultra 5 125H 16GB"),
            product("OFFE_MRA_U7_24", "HONOR MagicBook Art 14 2024 MRA-W7651 Intel Core Ultra 7 155H 32GB"),
            product("OFFE_MRA_U5_25", "HONOR MagicBook Art 14 2025 MRA-W5651 Intel Core Ultra 5 225H 16GB"),
            product("OFFE_MRA_QCOM", "HONOR MagicBook Art 14 2024 MRA-W5651 Snapdragon X Elite X1E-80-100 16GB"),
            product("OFFE_MRA_LONG", "HONOR MagicBook Art 14 2024 MRA-W56510 Intel Core Ultra 5 125H 16GB"),
            product("OFFE_BRN_H56", "HONOR MagicBook X14 BRN-H56 AMD Ryzen 5 7640HS 16GB"),
            product("OFFE_BRN_H76", "HONOR MagicBook X14 BRN-H76 AMD Ryzen 7 7840HS 16GB"),
        ];

        // Placeholder stays unverified, including embedded or mixed with marketing names.
        assert_eq!(extract_unverified_placeholder_code("MRA-XXX"), Some("MRA-XXX".to_string()));
        let mra_placeholder = machine("MRA-XXX", "Intel Core Ultra 5 125H", 16, &["MRA-XXX", "C233"]);
        let single = vec![
            catalog[0].clone(),
            product("OFFE_MRA_X56", "HONOR MagicBook Art 14 2024 MRA-X56 Intel Core Ultra 5 125H 16GB"),
        ];
        let diag = evaluate_support_match(&single, &mra_placeholder);
        assert!(diag.offerings.is_empty());
        assert!(!diag.ambiguous);
        assert_eq!(diag.basis, "UnverifiedPlaceholder");
        let mixed = machine(
            "MRA-XXX",
            "Intel Core Ultra 5 125H",
            16,
            &["MRA-XXX", "C233", "HONOR MagicBook Art 14 2024"],
        );
        assert_eq!(evaluate_support_match(&[catalog[0].clone()], &mixed).basis, "UnverifiedPlaceholder");
        let embedded = machine(
            "HONOR MRA-XXX",
            "Intel Core Ultra 5 125H",
            16,
            &["HONOR MagicBook Art 14 2024"],
        );
        assert_eq!(evaluate_support_match(&[catalog[0].clone()], &embedded).basis, "UnverifiedPlaceholder");

        // Concrete MRA builds isolate platform, year and CPU.
        let concrete = machine(
            "MRA-W5651",
            "Intel(R) Core(TM) Ultra 5 125H",
            16,
            &["MRA-W5651", "HONOR MagicBook Art 14 2024"],
        );
        let match_diag = evaluate_support_match(&catalog, &concrete);
        assert_eq!(match_diag.offerings, vec!["OFFE_MRA_U5_24"]);
        assert!(!match_diag.ambiguous);
        for cpu in ["Ultra 7 155H", "Ultra 5 225H"] {
            let conflict = vec![product(
                "conflict",
                &format!("HONOR MagicBook Art 14 2024 MRA-W5651 Intel Core {cpu} 16GB"),
            )];
            assert!(evaluate_support_match(&conflict, &concrete).offerings.is_empty());
        }
        let concrete_placeholder = machine(
            "MRA-XXX",
            "Intel Core Ultra 5 125H",
            16,
            &["MRA-XXX", "MRA-W5651", "HONOR MagicBook Art 14 2024"],
        );
        assert_eq!(
            evaluate_support_match(&[catalog[0].clone()], &concrete_placeholder).basis,
            "ExactHardwareCode"
        );
        assert!(evaluate_support_match(&[catalog[4].clone()], &concrete).offerings.is_empty());

        // Component specs never mask conflicting boards or become identity evidence.
        let with_gpu = machine(
            "MRA-W5651",
            "Intel(R) Core(TM) Ultra 5 125H",
            16,
            &["MRA-W5651", "HONOR MagicBook Art 14 2024", "RTX-4060"],
        );
        let sibling = product(
            "OFFE_MRA_LONG",
            "HONOR MagicBook Art 14 2024 MRA-W56510 Intel Core Ultra 5 125H RTX-4060 16GB",
        );
        assert!(evaluate_support_match(&[sibling.clone()], &with_gpu).offerings.is_empty());
        let spec_only = machine("RTX-4060", "Intel Core Ultra 5 125H", 16, &["RTX-4060"]);
        assert!(evaluate_support_match(&[sibling], &spec_only).offerings.is_empty());
        let marketing_only = catalog[0].clone();
        let mut marketing = marketing_only;
        marketing.description = marketing.description.replace("MRA-W5651", "RTX-4060");
        assert_eq!(
            evaluate_support_match(&[marketing], &concrete).offerings.len(),
            1
        );

        let duplicated = vec![catalog[0].clone(), catalog[0].clone()];
        assert_eq!(evaluate_support_match(&duplicated, &concrete).offerings.len(), 1);

        // Platform isolation.
        let snapdragon = machine(
            "MRA-W5651",
            "Qualcomm Snapdragon X Elite X1E-80-100",
            16,
            &["MRA-W5651", "2024"],
        );
        let qcom = evaluate_support_match(&catalog, &snapdragon);
        assert_eq!(qcom.offerings, vec!["OFFE_MRA_QCOM"]);
        assert!(evaluate_support_match(&[catalog[0].clone()], &snapdragon).offerings.is_empty());

        // Conflicting years/platforms without discriminator are ambiguous, not a guess.
        let no_cpu = machine("MRA-W5651", "", 16, &["MRA-W5651"]);
        let years = evaluate_support_match(&[catalog[0].clone(), catalog[2].clone()], &no_cpu);
        assert!(years.ambiguous && years.offerings.is_empty());
        assert!(years.reason.as_deref().unwrap_or("").contains("years"));
        let platforms = evaluate_support_match(&[catalog[0].clone(), catalog[3].clone()], &no_cpu);
        assert!(platforms.ambiguous && platforms.offerings.is_empty());
        assert!(platforms.reason.as_deref().unwrap_or("").contains("platforms"));

        // Template BRN fallback requires and respects CPU tiers.
        let brn_no_cpu = machine("BRN-HXXB", "", 16, &["BRN-HXXB"]);
        let diag = evaluate_support_match(&catalog, &brn_no_cpu);
        assert!(diag.offerings.is_empty());
        assert_eq!(diag.basis, "MissingCpuTier");
        let brn_r5 = machine("BRN-HXXB", "AMD Ryzen 5 7640HS", 16, &["BRN-HXXB"]);
        let (offerings, _) = match_template_offerings(&catalog, &brn_r5);
        assert_eq!(offerings, vec!["OFFE_BRN_H56"]);
        let brn_r7 = machine("BRN-HXXB", "AMD Ryzen 7 7840HS", 16, &["BRN-HXXB"]);
        let (offerings, _) = match_template_offerings(&catalog, &brn_r7);
        assert_eq!(offerings, vec!["OFFE_BRN_H76"]);
    }
}
