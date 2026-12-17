//! Optional features. Each one has a key under `[features]` in config.toml and is off by default.

pub mod wrap;

use log::warn;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use tao::event_loop::EventLoopProxy;

use crate::CustomEvent;

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct FeaturesConfig {
    pub wrap_switch: bool,
    pub wrap_move: bool,
    #[serde(flatten)]
    pub unknown: BTreeMap<String, toml::Value>,
}

/// Starts the features that are on and stops the ones that are off. Called on load and on reload.
pub fn apply(config: &FeaturesConfig, proxy: &EventLoopProxy<CustomEvent>) {
    for key in config.unknown.keys() {
        warn!("Unknown feature '{}' in [features], ignored", key);
    }
    wrap::apply(config.wrap_switch, config.wrap_move, proxy);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    struct Wrapper {
        #[serde(default)]
        features: FeaturesConfig,
    }

    fn parse(toml_text: &str) -> FeaturesConfig {
        toml::from_str::<Wrapper>(toml_text).unwrap().features
    }

    #[test]
    fn missing_section_means_all_off() {
        let f = parse("");
        assert!(!f.wrap_switch);
        assert!(!f.wrap_move);
        assert!(f.unknown.is_empty());
    }

    #[test]
    fn missing_key_means_off() {
        let f = parse("[features]\nwrap_switch = true\n");
        assert!(f.wrap_switch);
        assert!(!f.wrap_move);
    }

    #[test]
    fn unknown_key_is_kept_aside() {
        let f = parse("[features]\nwrap_move = true\nsomething_new = true\n");
        assert!(f.wrap_move);
        assert_eq!(f.unknown.keys().collect::<Vec<_>>(), vec!["something_new"]);
    }
}
