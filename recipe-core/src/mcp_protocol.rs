//! MCP protocol version negotiation, shared by native and Wasm transports.
use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ProtocolEra {
    Modern,
    Legacy,
}

// Order within each era is newest first for legacy fallback and discovery.
pub const PROTOCOLS: &[(&str, ProtocolEra)] = &[
    ("2026-07-28", ProtocolEra::Modern),
    ("2025-11-25", ProtocolEra::Legacy),
    ("2025-06-18", ProtocolEra::Legacy),
    ("2025-03-26", ProtocolEra::Legacy),
    ("2024-11-05", ProtocolEra::Legacy),
];

pub fn protocol_era(version: &str) -> Option<ProtocolEra> {
    PROTOCOLS
        .iter()
        .find(|(v, _)| *v == version)
        .map(|(_, era)| *era)
}

pub fn supported_protocols() -> Vec<&'static str> {
    PROTOCOLS.iter().map(|(version, _)| *version).collect()
}

pub fn negotiate_protocol(requested: Option<&Value>) -> &'static str {
    let legacy = || {
        PROTOCOLS
            .iter()
            .filter(|(_, era)| *era == ProtocolEra::Legacy)
    };
    requested
        .and_then(Value::as_str)
        .and_then(|version| {
            legacy()
                .find(|(supported, _)| *supported == version)
                .map(|(version, _)| *version)
        })
        .unwrap_or_else(|| legacy().next().expect("at least one legacy protocol").0)
}
