//! A single recent list in last-connected order. Read both legacy group flags.
use crate::identity::app_home;
use std::{collections::HashSet, fs, io};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Device {
    pub id: String,
    pub name: String,
}

fn valid_code(id: &str) -> bool {
    id.len() == 9 && id.bytes().all(|b| b.is_ascii_digit())
}

impl Device {
    pub(super) fn new(id: &str) -> Self {
        // Never use an invitation or a raw unvalidated input as the device name.
        let id = if valid_code(id) { id } else { "" };
        Self {
            id: id.to_owned(),
            name: format!("远程设备 {}", id.get(5..).unwrap_or_default()),
        }
    }

    pub(super) fn matches(&self, query: &str) -> bool {
        let query = query.trim();
        let compact: String = query.split_whitespace().collect();
        self.id.contains(&compact) || self.name.to_lowercase().contains(&query.to_lowercase())
    }
}

pub(super) fn clean_name(raw: &str) -> String {
    // Preserve non-BMP characters and emoji joiners; never split a UTF-8 code point.
    let text: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || c.is_whitespace() {
                ' '
            } else {
                c
            }
        })
        .collect();
    let text = text.trim();
    // Do not turn a pasted temporary password or invitation into a saved nickname.
    let compact: String = text.split_whitespace().collect();
    if (compact.len() == 8 && compact.bytes().all(|b| b.is_ascii_digit()))
        || compact
            .split_once('/')
            .is_some_and(|(id, _)| valid_code(id))
    {
        return String::new();
    }
    let name: String = text.chars().take(24).collect();
    name.trim_end().to_owned()
}

pub(super) fn remember(rows: &mut Vec<Device>, id: &str) {
    if !valid_code(id) {
        return;
    }
    let device = rows
        .iter()
        .find(|row| row.id == id)
        .cloned()
        .unwrap_or_else(|| Device::new(id));
    rows.retain(|row| row.id != id);
    rows.insert(0, device);
}

fn decode(bytes: &[u8]) -> Vec<Device> {
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    for line in bytes.split(|&byte| byte == b'\n') {
        let Ok(line) = std::str::from_utf8(line) else {
            continue;
        };
        let mut parts = line.trim_end_matches('\r').split('\t');
        let (Some(id), Some(name), Some(flag), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if !valid_code(id) || !matches!(flag, "0" | "1") || !seen.insert(id) {
            continue;
        }
        let mut row = Device::new(id);
        let name = clean_name(name);
        if !name.is_empty() {
            row.name = name;
        }
        rows.push(row);
    }
    rows
}

fn encode(rows: &[Device]) -> String {
    let mut text = String::new();
    let mut seen = HashSet::new();
    for row in rows {
        if valid_code(&row.id) && seen.insert(&row.id) {
            text.push_str(&row.id);
            text.push('\t');
            text.push_str(&clean_name(&row.name));
            text.push_str("\t0\n"); // Preserve the three-column file format.
        }
    }
    text
}

pub(super) fn load() -> Vec<Device> {
    fs::read(app_home().join("devices.tsv"))
        .map(|bytes| decode(&bytes))
        .unwrap_or_default()
}

pub(super) fn save(rows: &[Device]) -> io::Result<()> {
    let dir = app_home();
    fs::create_dir_all(&dir)?;
    let temp = dir.join(format!("devices.{}.tmp", std::process::id()));
    fs::write(&temp, encode(rows))?;
    fs::rename(temp, dir.join("devices.tsv"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_preserves_recent_order_and_names() {
        let mut rows = vec![Device::new("123456789"), Device::new("002345678")];
        rows[0].name = "A 的电脑 👩‍💻".into();
        let text = encode(&rows);
        assert_eq!(
            text,
            "123456789\tA 的电脑 👩‍💻\t0\n002345678\t远程设备 5678\t0\n"
        );
        assert_eq!(decode(text.as_bytes()), rows);
    }

    #[test]
    fn recall_moves_to_front_and_keeps_first_alias() {
        let mut rows = decode(b"123456789\tA\t0\n234567891\tB\t1\n");
        rows.push(Device::new("234567891"));
        remember(&mut rows, "234567891");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name, "B");
        assert_eq!(rows[1].name, "A");
        remember(&mut rows, "345678912");
        assert_eq!(rows[0], Device::new("345678912"));
    }

    #[test]
    fn searches_grouped_codes_unicode_and_case_insensitive_names() {
        let mut row = Device::new("123456789");
        row.name = "公司 Laptop 🖥".into();
        for query in ["123 456 789", " 345 ", "lAPtOp", "公司", "🖥", ""] {
            assert!(row.matches(query));
        }
        assert!(!row.matches("345x"));
    }

    #[test]
    fn malformed_or_duplicate_rows_do_not_hide_later_devices() {
        let bytes = b"123456789\tBad\t2\n1111\tX\t0\n123456789\tFirst\t1\r\n\
                      123456789\tLast\t0\n222222222\tX\t0\textra\n333333333\t\xff\t0\n\
                      444444444\t\t0\n";
        let rows = decode(bytes);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name, "First");
        assert_eq!(rows[1].name, "远程设备 4444");
    }

    #[test]
    fn only_valid_codes_are_remembered_and_secrets_are_not_aliases() {
        let invitation = format!("123456789/{}/-", "a".repeat(64));
        let mut rows = vec![];
        for input in [
            invitation.as_str(),
            "01234567",
            "123 456 789",
            "12345678X",
            "",
        ] {
            remember(&mut rows, input);
            rows.push(Device::new(input));
        }
        assert!(encode(&rows).is_empty());
        assert!(clean_name(&invitation).is_empty());
        assert!(clean_name("0123 4567").is_empty());
    }

    #[test]
    fn names_cannot_inject_fields_or_rows() {
        let mut row = Device::new("123456789");
        row.name = format!("  工作\t站\r\n\0{}", "🙂".repeat(30));
        let text = encode(&[row]);
        assert_eq!(text.lines().count(), 1);
        assert_eq!(text.matches('\t').count(), 2);
        let row = &decode(text.as_bytes())[0];
        assert_eq!(row.name.chars().count(), 24);
        assert!(!row.name.chars().any(char::is_control));
    }
}
