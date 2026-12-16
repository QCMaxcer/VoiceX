use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TapTrigger {
    #[default]
    Off,
    DoubleTap,
    TripleTap,
}

impl TapTrigger {
    pub(crate) fn count(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::DoubleTap => 2,
            Self::TripleTap => 3,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BotTarget {
    pub uuid: uuid::Uuid,
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DispatchConfig {
    pub ai_dispatch_trigger: TapTrigger,
    pub translation_trigger: TapTrigger,
    pub target: Option<BotTarget>,
}

impl Default for DispatchConfig {
    fn default() -> Self {
        Self::from_official("double_tap")
    }
}

impl DispatchConfig {
    fn from_official(official: &str) -> Self {
        Self {
            ai_dispatch_trigger: TapTrigger::Off,
            translation_trigger: if official == "off" {
                TapTrigger::Off
            } else {
                TapTrigger::DoubleTap
            },
            target: None,
        }
    }

    pub(crate) fn dispatch_count(&self) -> u8 {
        if self.target.is_some() {
            self.ai_dispatch_trigger.count()
        } else {
            0
        }
    }

    fn validate(&self) -> io::Result<()> {
        if self.ai_dispatch_trigger != TapTrigger::Off
            && self.ai_dispatch_trigger == self.translation_trigger
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Duplicate tap triggers in ai-dispatch.json",
            ));
        }
        Ok(())
    }
}

pub(crate) struct ConfigFile {
    path: PathBuf,
    deferred_initialization: bool,
}

impl ConfigFile {
    pub(crate) fn initialize(
        root: &Path,
        official: impl FnOnce() -> Result<String, crate::storage::StorageError>,
    ) -> io::Result<Self> {
        let mut file = Self {
            path: root.join("ai-dispatch.json"),
            deferred_initialization: false,
        };
        if !file.path.try_exists()? {
            let trigger = match official() {
                Ok(trigger) => trigger,
                Err(_) => {
                    log::warn!("Could not read official settings; deferring dispatch config initialization");
                    file.deferred_initialization = true;
                    return Ok(file);
                }
            };
            let temp = file.stage(&DispatchConfig::from_official(&trigger))?;
            match temp.persist_noclobber(&file.path) {
                Ok(_) => {}
                // Another instance initialized the file after the existence check.
                Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.error),
            }
        }
        Ok(file)
    }

    pub(crate) fn read(&self) -> io::Result<DispatchConfig> {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(err) if self.deferred_initialization && err.kind() == io::ErrorKind::NotFound => {
                return Ok(DispatchConfig::default());
            }
            Err(err) => return Err(err),
        };
        let config: DispatchConfig = serde_json::from_slice(&bytes)?;
        config.validate()?;
        Ok(config)
    }

    #[allow(dead_code)] // Used by phase 2; no settings commands in phase 1.
    pub(crate) fn write(&self, config: &DispatchConfig) -> io::Result<()> {
        self.stage(config)?
            .persist(&self.path)
            .map_err(|e| e.error)?;
        Ok(())
    }

    fn stage(&self, config: &DispatchConfig) -> io::Result<tempfile::NamedTempFile> {
        config.validate()?;
        let mut temp = tempfile::NamedTempFile::new_in(self.path.parent().expect("data root"))?;
        serde_json::to_writer_pretty(temp.as_file_mut(), config)?;
        Ok(temp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_config_inherits_official_trigger_once() {
        for (official, expected) in [
            ("off", TapTrigger::Off),
            ("double_tap", TapTrigger::DoubleTap),
        ] {
            let root = tempfile::tempdir().unwrap();
            let file = ConfigFile::initialize(root.path(), || Ok(official.into())).unwrap();
            let config = file.read().unwrap();
            assert_eq!(config.translation_trigger, expected);
            assert_eq!(config.ai_dispatch_trigger, TapTrigger::Off);
            assert_eq!(config.target, None);
            let file =
                ConfigFile::initialize(root.path(), || panic!("already initialized")).unwrap();
            assert_eq!(file.read().unwrap(), config);
        }
    }

    #[test]
    fn failed_validation_does_not_replace_config() {
        let root = tempfile::tempdir().unwrap();
        let file = ConfigFile::initialize(root.path(), || Ok("off".into())).unwrap();
        let config = DispatchConfig {
            ai_dispatch_trigger: TapTrigger::TripleTap,
            translation_trigger: TapTrigger::TripleTap,
            target: None,
        };
        assert_eq!(
            file.write(&config).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(file.read().unwrap().translation_trigger, TapTrigger::Off);
    }

    #[test]
    fn malformed_existing_file_is_not_overwritten_or_read_as_defaults() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("ai-dispatch.json");
        fs::write(&path, "{").unwrap();
        let file = ConfigFile::initialize(root.path(), || Ok("off".into())).unwrap();
        assert!(file.read().is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "{");
    }

    #[test]
    fn unreadable_official_settings_do_not_persist_defaults_before_restart() {
        let root = tempfile::tempdir().unwrap();
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE user_config (key TEXT PRIMARY KEY, value TEXT)")
            .unwrap();
        let read_official = || {
            crate::storage::read_settings_for_update(&db).map(|s| s.translation_trigger_mode)
        };
        assert_eq!(read_official().unwrap(), "double_tap");
        crate::storage::set_user_config_value_in(&db, "app_settings", "{").unwrap();

        let file = ConfigFile::initialize(root.path(), read_official).unwrap();
        assert_eq!(file.read().unwrap(), DispatchConfig::default());
        assert!(!file.path.exists());
        let official = crate::commands::settings::AppSettings {
            translation_trigger_mode: "off".into(),
            ..Default::default()
        };
        crate::storage::set_user_config_value_in(
            &db,
            "app_settings",
            &serde_json::to_string(&official).unwrap(),
        )
        .unwrap();
        let file = ConfigFile::initialize(root.path(), read_official).unwrap();
        assert_eq!(file.read().unwrap().translation_trigger, TapTrigger::Off);
        assert!(file.path.is_file());
    }
}
