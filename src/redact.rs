use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::Path;

const TOKEN_NEEDLES: &[&str] = &["ghp_", "github_pat_", "xox"];
const SECRET_ASSIGNMENTS: &[&str] = &["password=", "token=", "secret="];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FindingKind {
    PrivateKey,
    TokenPrefix,
    Ipv4Address,
    HomePath,
    EmailAddress,
    SecretAssignment,
    LocalHostname,
}

impl FindingKind {
    pub fn label(self) -> &'static str {
        match self {
            FindingKind::PrivateKey => "private key block marker",
            FindingKind::TokenPrefix => "token prefix",
            FindingKind::Ipv4Address => "IPv4 address",
            FindingKind::HomePath => "absolute path under /home/",
            FindingKind::EmailAddress => "email address",
            FindingKind::SecretAssignment => "secret assignment",
            FindingKind::LocalHostname => "local hostname",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub line: usize,
    pub column: usize,
    pub kind: FindingKind,
}

pub fn scan_text(text: &str, hostname: Option<&str>) -> Vec<Finding> {
    let mut findings = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line_number = index + 1;
        for (start, _) in find_substring_ci(line, "-----begin") {
            push(
                &mut findings,
                line_number,
                line,
                start,
                FindingKind::PrivateKey,
            );
        }
        for needle in TOKEN_NEEDLES {
            for (start, _) in find_substring_ci(line, needle) {
                push(
                    &mut findings,
                    line_number,
                    line,
                    start,
                    FindingKind::TokenPrefix,
                );
            }
        }
        for (start, _) in find_substring(line, "AKIA") {
            push(
                &mut findings,
                line_number,
                line,
                start,
                FindingKind::TokenPrefix,
            );
        }
        for (start, _) in find_substring(line, "/home/") {
            push(
                &mut findings,
                line_number,
                line,
                start,
                FindingKind::HomePath,
            );
        }
        for (start, _) in find_ipv4(line) {
            push(
                &mut findings,
                line_number,
                line,
                start,
                FindingKind::Ipv4Address,
            );
        }
        for (start, _) in find_emails(line) {
            push(
                &mut findings,
                line_number,
                line,
                start,
                FindingKind::EmailAddress,
            );
        }
        for needle in SECRET_ASSIGNMENTS {
            for (start, _) in find_substring_ci(line, needle) {
                push(
                    &mut findings,
                    line_number,
                    line,
                    start,
                    FindingKind::SecretAssignment,
                );
            }
        }
        if let Some(name) = hostname
            && !name.is_empty()
        {
            for (start, _) in find_substring_ci(line, name) {
                push(
                    &mut findings,
                    line_number,
                    line,
                    start,
                    FindingKind::LocalHostname,
                );
            }
        }
    }
    findings.sort_by(|a, b| {
        a.line
            .cmp(&b.line)
            .then(a.column.cmp(&b.column))
            .then(a.kind.label().cmp(b.kind.label()))
    });
    findings.dedup_by(|a, b| a.line == b.line && a.column == b.column && a.kind == b.kind);
    findings
}

pub fn scan_file(path: &Path, hostname: Option<&str>) -> io::Result<Vec<Finding>> {
    let text = fs::read_to_string(path)?;
    Ok(scan_text(&text, hostname))
}

fn push(findings: &mut Vec<Finding>, line: usize, text: &str, start: usize, kind: FindingKind) {
    let column = text[..start].chars().count() + 1;
    findings.push(Finding { line, column, kind });
}

fn find_substring_ci(haystack: &str, needle: &str) -> Vec<(usize, usize)> {
    let hay = haystack.as_bytes();
    let parts = needle.as_bytes();
    let mut out = Vec::new();
    if parts.is_empty() || hay.len() < parts.len() {
        return out;
    }
    for start in 0..=(hay.len() - parts.len()) {
        if hay[start..start + parts.len()]
            .iter()
            .zip(parts)
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
        {
            out.push((start, start + parts.len()));
        }
    }
    out
}

fn find_substring(haystack: &str, needle: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut offset = 0;
    while let Some(position) = haystack[offset..].find(needle) {
        let start = offset + position;
        out.push((start, start + needle.len()));
        offset = start + needle.len();
    }
    out
}

fn find_ipv4(line: &str) -> Vec<(usize, usize)> {
    let bytes = line.as_bytes();
    let mut out = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if !bytes[index].is_ascii_digit() {
            index += 1;
            continue;
        }
        let start = index;
        let mut position = index;
        let mut octets = 0;
        let mut matched_end = None;
        while octets < 4 {
            let digit_start = position;
            while position < bytes.len() && bytes[position].is_ascii_digit() {
                position += 1;
            }
            let digits = &line[digit_start..position];
            let value = digits.parse::<u32>().ok();
            let valid =
                !digits.is_empty() && digits.len() <= 3 && value.is_some_and(|value| value <= 255);
            if !valid {
                break;
            }
            octets += 1;
            if octets == 4 {
                matched_end = Some(position);
            } else if position + 1 < bytes.len()
                && bytes[position] == b'.'
                && bytes[position + 1].is_ascii_digit()
            {
                position += 1;
            } else {
                break;
            }
        }
        if let Some(end) = matched_end {
            let previous_ok =
                start == 0 || !(bytes[start - 1].is_ascii_digit() || bytes[start - 1] == b'.');
            let following_ok = end >= bytes.len() || !bytes[end].is_ascii_digit();
            if previous_ok && following_ok {
                out.push((start, end));
                index = end;
                continue;
            }
        }
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
    }
    out
}

fn find_emails(line: &str) -> Vec<(usize, usize)> {
    let bytes = line.as_bytes();
    let mut out = Vec::new();
    for (position, byte) in bytes.iter().enumerate() {
        if *byte != b'@' {
            continue;
        }
        let mut local_start = position;
        while local_start > 0 && is_local_char(bytes[local_start - 1]) {
            local_start -= 1;
        }
        if local_start == position {
            continue;
        }
        let mut domain_end = position + 1;
        while domain_end < bytes.len() && is_domain_char(bytes[domain_end]) {
            domain_end += 1;
        }
        let domain = &line[position + 1..domain_end];
        if domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.') {
            out.push((local_start, domain_end));
        }
    }
    out
}

fn is_local_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'%' | b'+' | b'-' | b'"')
}

fn is_domain_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-'
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(findings: &[Finding]) -> Vec<FindingKind> {
        findings.iter().map(|finding| finding.kind).collect()
    }

    #[test]
    fn private_key_marker_is_found() {
        let findings = scan_text("-----BEGIN RSA PRIVATE KEY-----", None);
        assert_eq!(kinds(&findings), vec![FindingKind::PrivateKey]);
        let findings = scan_text("-----begin certificate block-----", None);
        assert_eq!(kinds(&findings), vec![FindingKind::PrivateKey]);
    }

    #[test]
    fn token_prefixes_are_found() {
        for sample in [
            "key ghp_0123456789abcdef0123456789abcdef1234",
            "token github_pat_11AAAAAAA0AAAAAAAAAAAAAAAAAAA",
            "slack xoxb-123456789012-1234567890123",
            "aws AKIAIOSFODNN7EXAMPLE",
        ] {
            let findings = scan_text(sample, None);
            assert_eq!(kinds(&findings), vec![FindingKind::TokenPrefix], "{sample}");
        }
    }

    #[test]
    fn ipv4_addresses_are_found() {
        for sample in ["host 10.0.0.7 up", "gateway 192.168.1.255 down", "0.0.0.0"] {
            let findings = scan_text(sample, None);
            assert_eq!(kinds(&findings), vec![FindingKind::Ipv4Address], "{sample}");
        }
    }

    #[test]
    fn version_like_numbers_are_not_flagged() {
        assert!(scan_text("kernel 6.8.0-142-generic on glibc 2.39", None).is_empty());
        assert!(scan_text("999.1.1.1 exceeds octet range", None).is_empty());
        assert!(scan_text("resolution 1280x720 depth 24", None).is_empty());
    }

    #[test]
    fn home_paths_are_found() {
        let findings = scan_text("cache at /home/alice/.cache misses", None);
        assert_eq!(kinds(&findings), vec![FindingKind::HomePath]);
        assert_eq!(findings[0].column, 10);
    }

    #[test]
    fn email_addresses_are_found() {
        let findings = scan_text("contact user@example.com soon", None);
        assert_eq!(kinds(&findings), vec![FindingKind::EmailAddress]);
        assert!(scan_text("reply to @localhost only", None).is_empty());
    }

    #[test]
    fn secret_assignments_are_found_case_insensitively() {
        for sample in ["password=hunter2", "TOKEN=abc", "run secret=topsecret"] {
            let findings = scan_text(sample, None);
            assert_eq!(
                kinds(&findings),
                vec![FindingKind::SecretAssignment],
                "{sample}"
            );
        }
    }

    #[test]
    fn local_hostname_is_found_without_logging_it() {
        let findings = scan_text("login at BUILDHOST failed", Some("buildhost"));
        assert_eq!(kinds(&findings), vec![FindingKind::LocalHostname]);
        let serialized = serde_json::to_string(&findings).expect("findings serialize");
        assert!(!serialized.contains("buildhost"));
        assert!(!serialized.contains("BUILDHOST"));
    }

    #[test]
    fn clean_sample_passes() {
        let sample = "{\"version\":1,\"run\":{\"tier\":\"nested\"},\"environment\":{\"resolution\":\"1280x720\",\"kernel\":\"6.8.0-142-generic\"},\"notes\":[\"sample interval 500 ms\"]}";
        assert!(scan_text(sample, Some("buildhost")).is_empty());
    }

    #[test]
    fn line_and_column_are_reported() {
        let findings = scan_text("ok line\nsecond 10.0.0.1 here", None);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].line, 2);
        assert_eq!(findings[0].column, 8);
    }

    #[test]
    fn multiple_findings_are_sorted_and_deduplicated() {
        let findings = scan_text("xoxb-1 ghp_2 xoxb-1", None);
        assert_eq!(findings.len(), 3);
        assert_eq!(findings[0].line, 1);
        assert_eq!(findings[0].column, 1);
        assert_eq!(findings[1].column, 8);
        assert_eq!(findings[2].column, 14);
    }
}
