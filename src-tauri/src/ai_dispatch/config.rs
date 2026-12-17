use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Mutex,
};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TapTrigger {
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
pub struct BotTarget {
    pub uuid: uuid::Uuid,
    pub name: String,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ReplyAction {
    #[default]
    Off,
    Notify,
    Read,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchConfig {
    pub ai_dispatch_trigger: TapTrigger,
    pub translation_trigger: TapTrigger,
    pub target: Option<BotTarget>,
    #[serde(default)]
    pub reply_action: ReplyAction,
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
            reply_action: ReplyAction::Off,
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
    // Only populated if the startup migration could not be persisted.
    unpersisted_migration: Mutex<Option<DispatchConfig>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigView {
    #[serde(flatten)]
    pub config: DispatchConfig,
    pub migration_write_failed: bool,
}

impl ConfigFile {
    pub(crate) fn initialize(
        root: &Path,
        official: impl FnOnce() -> Result<String, crate::storage::StorageError>,
    ) -> io::Result<Self> {
        Self::initialize_with_persist(root, official, persist_replace)
    }

    fn initialize_with_persist(
        root: &Path,
        official: impl FnOnce() -> Result<String, crate::storage::StorageError>,
        persist_migration: impl FnOnce(tempfile::NamedTempFile, &Path) -> io::Result<()>,
    ) -> io::Result<Self> {
        let mut file = Self {
            path: root.join("ai-dispatch.json"),
            deferred_initialization: false,
            unpersisted_migration: Mutex::new(None),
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
        // Invalid/unreadable files still go through the ordinary read-error path.
        // Only recover from a failed write of a valid, migrated configuration.
        if let Ok(Some(config)) = file.migration() {
            if let Err(err) = file.write_with_persist(&config, persist_migration) {
                log::warn!(
                    "Could not persist ai-dispatch.json migration: {}",
                    err.kind()
                );
                *file.unpersisted_migration.get_mut().unwrap() = Some(config);
            }
        }
        Ok(file)
    }

    fn migration(&self) -> io::Result<Option<DispatchConfig>> {
        let (config, legacy) = Self::decode(&fs::read(&self.path)?)?;
        Ok(legacy.map(|action| DispatchConfig {
            reply_action: action,
            ..config
        }))
    }

    fn decode(bytes: &[u8]) -> io::Result<(DispatchConfig, Option<ReplyAction>)> {
        let json: serde_json::Value = serde_json::from_slice(bytes)?;
        let legacy = if json.get("replyAction").is_some() {
            None
        } else {
            Some(match json.get("replyNotification") {
                None | Some(serde_json::Value::Bool(false)) => ReplyAction::Off,
                Some(serde_json::Value::Bool(true)) => ReplyAction::Notify,
                Some(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "replyNotification must be a boolean in ai-dispatch.json",
                    ));
                }
            })
        };
        let config: DispatchConfig = serde_json::from_value(json)?;
        config.validate()?;
        Ok((config, legacy))
    }

    pub(crate) fn read(&self) -> io::Result<DispatchConfig> {
        self.view().map(|view| view.config)
    }

    pub(crate) fn view(&self) -> io::Result<ConfigView> {
        let migration = self
            .unpersisted_migration
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(config) = migration.as_ref() {
            return Ok(ConfigView {
                config: config.clone(),
                migration_write_failed: true,
            });
        }
        Ok(ConfigView {
            config: self.read_file()?,
            migration_write_failed: false,
        })
    }

    fn read_file(&self) -> io::Result<DispatchConfig> {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(err) if self.deferred_initialization && err.kind() == io::ErrorKind::NotFound => {
                return Ok(DispatchConfig::default());
            }
            Err(err) => return Err(err),
        };
        Self::decode(&bytes).map(|(config, _)| config)
    }

    pub(crate) fn write(&self, config: &DispatchConfig) -> io::Result<()> {
        let mut migration = self
            .unpersisted_migration
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.write_with_persist(config, persist_replace)?;
        *migration = None;
        Ok(())
    }

    pub(crate) fn save(&self, config: &DispatchConfig) -> Result<DispatchConfig, String> {
        match self.write(config) {
            Ok(()) => Ok(config.clone()),
            Err(err) if err.kind() == io::ErrorKind::InvalidData => {
                log::warn!("Rejected invalid ai-dispatch config: {err}");
                Err("invalid_config".to_owned())
            }
            Err(err) => {
                log::warn!("Failed to write ai-dispatch.json: {err}");
                Err("write_error".to_owned())
            }
        }
    }

    fn write_with_persist(
        &self,
        config: &DispatchConfig,
        persist: impl FnOnce(tempfile::NamedTempFile, &Path) -> io::Result<()>,
    ) -> io::Result<()> {
        let temp = self.stage(config)?;
        persist(temp, &self.path)
    }

    fn stage(&self, config: &DispatchConfig) -> io::Result<tempfile::NamedTempFile> {
        config.validate()?;
        let mut temp = tempfile::NamedTempFile::new_in(self.path.parent().expect("data root"))?;
        serde_json::to_writer_pretty(temp.as_file_mut(), config)?;
        Ok(temp)
    }
}

fn persist_replace(temp: tempfile::NamedTempFile, path: &Path) -> io::Result<()> {
    temp.persist(path).map(|_| ()).map_err(|e| e.error)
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
            reply_action: ReplyAction::Off,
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
        let read_official =
            || crate::storage::read_settings_for_update(&db).map(|s| s.translation_trigger_mode);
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

    #[test]
    fn save_rejects_duplicate_triggers_and_returns_persisted_config() {
        let root = tempfile::tempdir().unwrap();
        let file = ConfigFile::initialize(root.path(), || Ok("double_tap".into())).unwrap();

        for duplicate in [TapTrigger::DoubleTap, TapTrigger::TripleTap] {
            let invalid = DispatchConfig {
                ai_dispatch_trigger: duplicate,
                translation_trigger: duplicate,
                target: None,
                reply_action: ReplyAction::Off,
            };
            assert_eq!(file.save(&invalid).unwrap_err(), "invalid_config");
            assert_eq!(
                file.read().unwrap().translation_trigger,
                TapTrigger::DoubleTap
            );
        }

        let valid = DispatchConfig {
            ai_dispatch_trigger: TapTrigger::DoubleTap,
            translation_trigger: TapTrigger::TripleTap,
            target: Some(BotTarget {
                uuid: uuid::Uuid::from_u128(1),
                name: "Helper".into(),
            }),
            reply_action: ReplyAction::Notify,
        };
        assert_eq!(file.save(&valid).unwrap(), valid);
        assert_eq!(file.read().unwrap(), valid);
    }

    #[test]
    fn startup_migrates_old_configs_once_without_changing_targets_or_triggers() {
        for (old, expected) in [
            ("", ReplyAction::Off),
            (r#","replyNotification":false"#, ReplyAction::Off),
            (r#","replyNotification":true"#, ReplyAction::Notify),
        ] {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("ai-dispatch.json");
            let uuid = uuid::Uuid::new_v4();
            fs::write(
                &path,
                format!(r#"{{"aiDispatchTrigger":"double_tap","translationTrigger":"triple_tap","target":{{"uuid":"{uuid}","name":"Fixture"}}{old}}}"#),
            ).unwrap();
            let file = ConfigFile::initialize(root.path(), || panic!("must not replace triggers"))
                .unwrap();
            let config = file.read().unwrap();
            assert_eq!(config.reply_action, expected);
            assert_eq!(config.ai_dispatch_trigger, TapTrigger::DoubleTap);
            assert_eq!(config.translation_trigger, TapTrigger::TripleTap);
            assert_eq!(
                config.target,
                Some(BotTarget {
                    uuid,
                    name: "Fixture".to_owned()
                })
            );
            let bytes = fs::read(&path).unwrap();
            let saved: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert!(saved.get("replyNotification").is_none());
            assert_eq!(
                saved["replyAction"],
                serde_json::to_value(expected).unwrap()
            );
            let restarted = ConfigFile::initialize_with_persist(
                root.path(),
                || panic!("must not reinitialize"),
                |_, _| panic!("must not migrate again"),
            )
            .unwrap();
            assert_eq!(restarted.read().unwrap(), config);
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
    }

    #[test]
    fn malformed_legacy_values_keep_app_startup_and_fail_the_config_command() {
        use tauri::Manager;

        for legacy in [r#""true""#, "null", "1"] {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("ai-dispatch.json");
            let original = format!(
                r#"{{"aiDispatchTrigger":"double_tap","translationTrigger":"triple_tap","target":null,"replyNotification":{legacy}}}"#
            );
            fs::write(&path, &original).unwrap();
            let file = ConfigFile::initialize(root.path(), || panic!("existing config"))
                .expect("invalid legacy config must not abort app startup");
            assert_eq!(file.read().unwrap_err().kind(), io::ErrorKind::InvalidData);
            let app = tauri::test::mock_builder()
                .manage(file)
                .build(tauri::test::mock_context(tauri::test::noop_assets()))
                .unwrap();
            assert_eq!(
                crate::ai_dispatch::get_ai_dispatch_config(app.state())
                    .err()
                    .as_deref(),
                Some("read_error")
            );
            assert_eq!(fs::read(&path).unwrap(), original.as_bytes());
        }
    }

    #[test]
    fn a_new_action_ignores_any_legacy_value_without_rewriting() {
        for legacy in ["true", r#""true""#, "null", "1"] {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("ai-dispatch.json");
            let original = format!(
                r#"{{"aiDispatchTrigger":"double_tap","translationTrigger":"triple_tap","target":null,"replyAction":"read","replyNotification":{legacy}}}"#
            );
            fs::write(&path, &original).unwrap();
            let file = ConfigFile::initialize_with_persist(
                root.path(),
                || panic!("existing config"),
                |_, _| panic!("a new reply action must not trigger migration"),
            )
            .unwrap();
            assert_eq!(file.read().unwrap().reply_action, ReplyAction::Read);
            assert_eq!(fs::read(&path).unwrap(), original.as_bytes());
            file.save(&file.read().unwrap()).unwrap();
            assert!(!fs::read_to_string(&path)
                .unwrap()
                .contains("replyNotification"));
        }
    }

    #[test]
    fn failed_startup_migration_keeps_original_and_reports_failure_with_usable_config() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("ai-dispatch.json");
        let original = br#"{"aiDispatchTrigger":"double_tap","translationTrigger":"triple_tap","target":null,"replyNotification":true}"#;
        fs::write(&path, original).unwrap();
        let file = ConfigFile::initialize_with_persist(
            root.path(),
            || panic!("existing config"),
            |temp, target| {
                assert_eq!(target, path);
                assert_ne!(temp.path(), target);
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            },
        )
        .expect("migration replace failure must not prevent startup");
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(file.read().unwrap().reply_action, ReplyAction::Notify);
        let view = serde_json::to_value(file.view().unwrap()).unwrap();
        assert_eq!(view["migrationWriteFailed"], true);
        assert_eq!(view["replyAction"], "notify");
        assert!(view.get("replyNotification").is_none());

        let mut config = file.read().unwrap();
        config.reply_action = ReplyAction::Read;
        file.save(&config).unwrap();
        assert_eq!(file.read().unwrap().reply_action, ReplyAction::Read);
        assert!(!file.view().unwrap().migration_write_failed);
    }

    #[test]
    fn atomic_write_failures_keep_original_file_intact() {
        let root = tempfile::tempdir().unwrap();
        let file = ConfigFile::initialize(root.path(), || Ok("double_tap".into())).unwrap();
        let original = file.read().unwrap();
        let next = DispatchConfig {
            ai_dispatch_trigger: TapTrigger::TripleTap,
            translation_trigger: TapTrigger::DoubleTap,
            target: None,
            reply_action: ReplyAction::Off,
        };

        // Simulate atomic replace failure: original file must keep its previous contents.
        let err = file
            .write_with_persist(&next, |_temp, _path| {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "simulated replace failure",
                ))
            })
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(file.read().unwrap(), original);

        // Simulate temp-file staging failure in a missing parent directory: returns short error category.
        let broken = ConfigFile {
            path: root.path().join("missing-dir").join("ai-dispatch.json"),
            deferred_initialization: false,
            unpersisted_migration: Mutex::new(None),
        };
        assert_eq!(broken.save(&next).unwrap_err(), "write_error");
        assert!(!broken.path.exists());
    }
}
