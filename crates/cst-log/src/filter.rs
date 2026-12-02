use cst_collect::{DomainMask, EventDomain, SeverityLevel, SubscriptionFilter};

const NOISY_THIRD_PARTY_CRATES: &[&str] = &[
    "hyper",
    "hyper_util",
    "reqwest",
    "h2",
    "rustls",
    "tokio_util",
    "mio",
    "want",
    "chromiumoxide",
    "blade_graphics",
    "naga",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LevelRule {
    Off,
    AtLeast(SeverityLevel),
}

impl LevelRule {
    fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("off") || trimmed.eq_ignore_ascii_case("none") {
            return Some(Self::Off);
        }
        SeverityLevel::from_directive(trimmed).map(Self::AtLeast)
    }

    fn allows(self, level: SeverityLevel) -> bool {
        match self {
            Self::Off => false,
            Self::AtLeast(min) => level >= min,
        }
    }

    fn min_level(self) -> Option<SeverityLevel> {
        match self {
            Self::Off => None,
            Self::AtLeast(min) => Some(min),
        }
    }
}

#[derive(Clone, Debug)]
struct TargetRule {
    normalized_target: String,
    rule: LevelRule,
}

/// Parsed `CST_LOG` filter rules (`trace` merged into `debug`; invalid fragments ignored and
/// falling back to `info`, with noisy third-party transport crates defaulting to `warn`).
#[derive(Clone, Debug)]
pub struct LogFilter {
    default_rule: LevelRule,
    domain_rules: [Option<LevelRule>; 8],
    target_rules: Vec<TargetRule>,
}

impl Default for LogFilter {
    fn default() -> Self {
        Self {
            default_rule: LevelRule::AtLeast(SeverityLevel::Info),
            domain_rules: [None; 8],
            target_rules: Vec::new(),
        }
    }
}

fn normalize_ident(raw: &str) -> String {
    raw.trim().to_ascii_lowercase().replace('-', "_")
}

fn domain_index(domain: EventDomain) -> usize {
    match domain {
        EventDomain::Process => 0,
        EventDomain::Desktop => 1,
        EventDomain::Client => 2,
        EventDomain::Server => 3,
        EventDomain::Session => 4,
        EventDomain::Model => 5,
        EventDomain::Tool => 6,
        EventDomain::Lifecycle => 7,
    }
}

impl LogFilter {
    pub fn from_env() -> Self {
        let raw = std::env::var("CST_LOG").ok();
        Self::parse(raw.as_deref())
    }

    pub fn parse(raw: Option<&str>) -> Self {
        let mut filter = Self::default();
        let Some(raw) = raw else {
            return filter;
        };
        for fragment in raw.split(',') {
            let trimmed = fragment.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some((lhs, rhs)) = trimmed.split_once('=') {
                let target_raw = lhs.trim();
                let Some(rule) = LevelRule::parse(rhs) else {
                    continue;
                };
                if target_raw.is_empty() {
                    continue;
                }
                if let Some(domain) = EventDomain::from_name(target_raw) {
                    filter.domain_rules[domain_index(domain)] = Some(rule);
                }
                let norm = normalize_ident(target_raw);
                if let Some(existing) = filter
                    .target_rules
                    .iter_mut()
                    .find(|item| item.normalized_target == norm)
                {
                    existing.rule = rule;
                } else {
                    filter.target_rules.push(TargetRule {
                        normalized_target: norm,
                        rule,
                    });
                }
            } else if let Some(rule) = LevelRule::parse(trimmed) {
                filter.default_rule = rule;
            }
        }
        // Sort longest prefix first so module-specific rules override crate-level rules.
        filter
            .target_rules
            .sort_by_key(|a| std::cmp::Reverse(a.normalized_target.len()));
        filter
    }

    pub fn allows_collected(
        &self,
        domain: EventDomain,
        crate_name: &str,
        module_path: &str,
        level: SeverityLevel,
    ) -> bool {
        if let Some(rule) = self.match_target_rule(crate_name, module_path) {
            return rule.allows(level);
        }
        if let Some(domain_rule) = self.domain_rules[domain_index(domain)] {
            return domain_rule.allows(level);
        }
        self.default_for_crate(crate_name).allows(level)
    }

    pub fn allows_diagnostic(
        &self,
        crate_name: &str,
        module_path: &str,
        level: SeverityLevel,
    ) -> bool {
        if let Some(rule) = self.match_target_rule(crate_name, module_path) {
            return rule.allows(level);
        }
        self.default_for_crate(crate_name).allows(level)
    }

    pub fn subscription_filter(&self) -> SubscriptionFilter {
        let mut mask = DomainMask::NONE;
        let mut min_lvl: Option<SeverityLevel> = None;

        for domain in EventDomain::ALL_DOMAINS {
            let effective = self.domain_rules[domain_index(domain)].unwrap_or(self.default_rule);
            if let Some(lvl) = effective.min_level() {
                mask = mask.union(DomainMask::single(domain));
                min_lvl = Some(min_lvl.map_or(lvl, |cur| cur.min(lvl)));
            }
        }
        for target_rule in &self.target_rules {
            if let Some(lvl) = target_rule.rule.min_level() {
                mask = DomainMask::ALL;
                min_lvl = Some(min_lvl.map_or(lvl, |cur| cur.min(lvl)));
            }
        }

        match min_lvl {
            Some(lvl) => SubscriptionFilter::new(mask, lvl),
            None => SubscriptionFilter::new(DomainMask::NONE, SeverityLevel::Fatal),
        }
    }

    fn match_target_rule(&self, crate_name: &str, module_path: &str) -> Option<LevelRule> {
        let norm_mod = normalize_ident(module_path);
        let norm_crate = normalize_ident(crate_name);
        for item in &self.target_rules {
            let pat = item.normalized_target.as_str();
            if norm_crate == pat
                || norm_mod == pat
                || (norm_mod.starts_with(pat)
                    && norm_mod[pat.len()..].starts_with("::"))
            {
                return Some(item.rule);
            }
        }
        None
    }

    fn default_for_crate(&self, crate_name: &str) -> LevelRule {
        let norm = normalize_ident(crate_name);
        if NOISY_THIRD_PARTY_CRATES.contains(&norm.as_str()) {
            match self.default_rule {
                LevelRule::Off => LevelRule::Off,
                LevelRule::AtLeast(lvl) => LevelRule::AtLeast(lvl.max(SeverityLevel::Warn)),
            }
        } else {
            self.default_rule
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_trace_to_debug_ignores_invalid_fragments_and_quiets_hyper_by_default() {
        let f = LogFilter::parse(Some("invalid_token, cst-tui=trace, model=debug, bad=xyz"));
        assert!(f.allows_collected(
            EventDomain::Desktop,
            "cst-tui",
            "cst_tui::engine",
            SeverityLevel::Debug
        ));
        assert!(f.allows_collected(
            EventDomain::Model,
            "cst-kit",
            "cst_kit::collect_bridge",
            SeverityLevel::Debug
        ));
        assert!(!f.allows_collected(
            EventDomain::Server,
            "cst-server",
            "cst_server::routes",
            SeverityLevel::Debug
        ));
        assert!(f.allows_collected(
            EventDomain::Server,
            "cst-server",
            "cst_server::routes",
            SeverityLevel::Info
        ));
        assert!(!f.allows_diagnostic("hyper", "hyper::proto::h1", SeverityLevel::Info));
        assert!(f.allows_diagnostic("hyper", "hyper::proto::h1", SeverityLevel::Warn));
    }
}
