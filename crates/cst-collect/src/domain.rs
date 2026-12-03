use serde::{Deserialize, Serialize};

/// Eight runtime collection domains covering `cst-pilot.exe`, `cst-server.exe`, and `cst-updater.exe`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[repr(u16)]
pub enum EventDomain {
    Process = 1 << 0,
    Desktop = 1 << 1,
    Client = 1 << 2,
    Server = 1 << 3,
    Session = 1 << 4,
    Model = 1 << 5,
    Tool = 1 << 6,
    Lifecycle = 1 << 7,
}

impl EventDomain {
    pub const ALL_DOMAINS: [Self; 8] = [
        Self::Process,
        Self::Desktop,
        Self::Client,
        Self::Server,
        Self::Session,
        Self::Model,
        Self::Tool,
        Self::Lifecycle,
    ];

    pub const fn bit(self) -> u16 {
        self as u16
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Process => "process",
            Self::Desktop => "desktop",
            Self::Client => "client",
            Self::Server => "server",
            Self::Session => "session",
            Self::Model => "model",
            Self::Tool => "tool",
            Self::Lifecycle => "lifecycle",
        }
    }

    pub fn from_name(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "process" => Some(Self::Process),
            "desktop" | "tui" => Some(Self::Desktop),
            "client" => Some(Self::Client),
            "server" => Some(Self::Server),
            "session" => Some(Self::Session),
            "model" => Some(Self::Model),
            "tool" => Some(Self::Tool),
            "lifecycle" => Some(Self::Lifecycle),
            _ => None,
        }
    }
}

/// Compact bitmask over [`EventDomain`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DomainMask(u16);

impl DomainMask {
    pub const NONE: Self = Self(0);
    pub const ALL: Self = Self(0x00FF);

    pub const fn from_bits(bits: u16) -> Self {
        Self(bits & 0x00FF)
    }

    pub const fn bits(self) -> u16 {
        self.0
    }

    pub const fn single(domain: EventDomain) -> Self {
        Self(domain.bit())
    }

    pub const fn contains(self, domain: EventDomain) -> bool {
        (self.0 & domain.bit()) != 0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl Default for DomainMask {
    fn default() -> Self {
        Self::ALL
    }
}

/// Five canonical severity levels (`trace` from external libraries maps to `Debug`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[repr(u8)]
pub enum SeverityLevel {
    Debug = 0,
    Info = 1,
    Warn = 2,
    Error = 3,
    Fatal = 4,
}

impl SeverityLevel {
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Debug),
            1 => Some(Self::Info),
            2 => Some(Self::Warn),
            3 => Some(Self::Error),
            4 => Some(Self::Fatal),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
            Self::Fatal => "fatal",
        }
    }

    pub fn from_directive(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "trace" | "debug" => Some(Self::Debug),
            "info" => Some(Self::Info),
            "warn" | "warning" => Some(Self::Warn),
            "error" => Some(Self::Error),
            "fatal" => Some(Self::Fatal),
            _ => None,
        }
    }
}

/// Physical OS process role writing or owning the collection hub.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProcessRole {
    Desktop,
    Server,
    Updater,
}

impl ProcessRole {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Server => "server",
            Self::Updater => "updater",
        }
    }

    pub const fn instance_prefix(self) -> &'static str {
        match self {
            Self::Desktop => "app",
            Self::Server => "srv",
            Self::Updater => "upd",
        }
    }
}

/// Distinguishes native Rust process events from browser events proxied by `cst-server`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EventOrigin {
    #[default]
    #[serde(rename = "native")]
    NativeProcess,
    #[serde(rename = "web")]
    WebFrontend,
}

impl EventOrigin {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NativeProcess => "native",
            Self::WebFrontend => "web",
        }
    }
}

/// Fast subscriber pre-filter evaluated before invoking subscriber callbacks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubscriptionFilter {
    pub domains: DomainMask,
    pub min_level: SeverityLevel,
}

impl SubscriptionFilter {
    pub const fn all(min_level: SeverityLevel) -> Self {
        Self {
            domains: DomainMask::ALL,
            min_level,
        }
    }

    pub const fn new(domains: DomainMask, min_level: SeverityLevel) -> Self {
        Self { domains, min_level }
    }

    pub fn matches(&self, domain: EventDomain, level: SeverityLevel) -> bool {
        self.domains.contains(domain) && level >= self.min_level
    }
}

impl Default for SubscriptionFilter {
    fn default() -> Self {
        Self::all(SeverityLevel::Info)
    }
}
