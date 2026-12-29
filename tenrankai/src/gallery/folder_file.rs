//! Reading and changing the `_folder.md` of a folder.

use super::{FolderConfig, FolderHideFaces, FolderMetadata, Gallery, GalleryError};
use crate::permissions::PermissionConfig;
use crate::storage::StorageError;
use toml_edit::{DocumentMut, Item, Value};
use tracing::warn;

/// A folder's `_folder.md`. To change a setting, read the file, change that
/// one and write it back, so that all others stay.
#[derive(Debug, Default)]
pub(crate) struct FolderFile {
    pub settings: DocumentMut,
    pub description: String,
}

impl FolderFile {
    pub(crate) fn path(folder: &str) -> String {
        if folder.is_empty() {
            "_folder.md".to_string()
        } else {
            format!("{folder}/_folder.md")
        }
    }

    fn parse(content: &str) -> Result<Self, String> {
        if !content.trim_start().starts_with("+++") {
            return Ok(Self {
                settings: DocumentMut::new(),
                description: content.to_string(),
            });
        }
        let mut parts = content.splitn(3, "+++").skip(1);
        let (Some(settings), Some(description)) = (parts.next(), parts.next()) else {
            return Err("the settings have no +++ at the end".to_string());
        };
        Ok(Self {
            settings: settings
                .parse()
                .map_err(|e: toml_edit::TomlError| e.to_string())?,
            description: description.trim().to_string(),
        })
    }

    pub(crate) fn config(&self) -> Result<FolderConfig, String> {
        toml_edit::de::from_str(&self.settings.to_string()).map_err(|e| e.to_string())
    }

    fn content(&self) -> String {
        let settings = self.settings.to_string();
        if settings.trim().is_empty() && !self.description.trim_start().starts_with("+++") {
            return self.description.clone();
        }
        let end = if settings.ends_with('\n') { "" } else { "\n" };
        let start = if settings.starts_with('\n') { "" } else { "\n" };
        format!("+++{start}{settings}{end}+++\n{}", self.description)
    }

    /// Set a list of texts, or remove it if it's empty.
    pub(crate) fn set_list(&mut self, key: &str, texts: &[String]) {
        if texts.is_empty() {
            self.settings.remove(key);
        } else {
            self.settings[key] = toml_edit::value(texts.iter().collect::<toml_edit::Array>());
        }
    }

    pub(crate) fn set_switch(&mut self, key: &str, on: Option<bool>) {
        match on {
            Some(on) => self.settings[key] = toml_edit::value(on),
            None => {
                self.settings.remove(key);
            }
        }
    }

    pub(crate) fn set_hide_faces(&mut self, setting: Option<&FolderHideFaces>) {
        // It can be a value or a table, and a table must come after the values
        self.settings.remove("hide_faces");
        let value = match setting {
            None => return,
            Some(FolderHideFaces::Switch(on)) => Value::from(*on),
            Some(FolderHideFaces::Settings(settings)) => {
                let mut table = toml_edit::InlineTable::new();
                table.insert("style", settings.style.as_str().into());
                table.insert("check_first", settings.check_first.into());
                Value::InlineTable(table)
            }
        };
        self.settings["hide_faces"] = toml_edit::value(value);
    }

    pub(crate) fn add_user_role(&mut self, username: &str, role: &str) -> Result<(), String> {
        let mut user_roles = self.config()?.permissions.user_roles;
        match user_roles.iter_mut().find(|r| r.username == username) {
            Some(user) if user.roles.iter().any(|r| r == role) => {}
            Some(user) => user.roles.push(role.to_string()),
            None => user_roles.push(crate::permissions::UserRole::new(
                username.to_string(),
                vec![role.to_string()],
            )),
        }
        let user_roles: toml_edit::Array = user_roles
            .iter()
            .map(|user| {
                let mut table = toml_edit::InlineTable::new();
                table.insert("username", user.username.as_str().into());
                table.insert(
                    "roles",
                    Value::Array(user.roles.iter().collect::<toml_edit::Array>()),
                );
                Value::InlineTable(table)
            })
            .collect();
        let permissions = self
            .settings
            .entry("permissions")
            .or_insert_with(toml_edit::table);
        permissions
            .as_table_like_mut()
            .ok_or("permissions isn't a table")?
            .insert("user_roles", Item::Value(Value::Array(user_roles)));
        Ok(())
    }
}

fn closed(hide_faces: bool) -> FolderMetadata {
    FolderMetadata {
        config: FolderConfig {
            permissions: PermissionConfig::closed(),
            hide_faces: hide_faces.then_some(FolderHideFaces::Switch(true)),
            ..Default::default()
        },
        description_markdown: String::new(),
    }
}

impl Gallery {
    pub(crate) async fn read_folder_file(&self, folder: &str) -> Result<FolderFile, GalleryError> {
        let path = FolderFile::path(folder);
        match self.source_storage.read_to_string(&path).await {
            Ok(content) => FolderFile::parse(&content)
                .and_then(|file| file.config().map(|_| file))
                .map_err(|error| GalleryError::BrokenFolderFile { path, error }),
            Err(StorageError::NotFound(_)) => Ok(FolderFile::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub(crate) async fn write_folder_file(
        &self,
        folder: &str,
        file: &FolderFile,
    ) -> Result<(), GalleryError> {
        let path = FolderFile::path(folder);
        // The server ignores a file that it can't read
        let content = file.content();
        if let Err(error) = FolderFile::parse(&content).and_then(|file| file.config()) {
            return Err(GalleryError::BrokenFolderFile { path, error });
        }
        let storage = &self.source_storage;
        if storage.storage_type() != "filesystem" {
            return Ok(storage.write(&path, content.into()).await?);
        }
        // Never there in part, because it says who may see the folder
        let part = super::rename::in_folder(
            folder,
            &format!(
                "{}{}",
                tenrankai_storage::STAGING_PREFIX,
                uuid::Uuid::new_v4()
            ),
        );
        storage.write(&part, content.into()).await?;
        let result = storage.copy(&part, &path).await;
        storage.delete(&part).await?;
        Ok(result?)
    }

    /// Read folder metadata directly from storage (bypasses cache)
    /// Use read_folder_metadata_full() for cached access
    pub(crate) async fn read_folder_metadata_from_storage(
        &self,
        folder: &str,
    ) -> Option<FolderMetadata> {
        let path = FolderFile::path(folder);
        let content = match self.source_storage.read_to_string(&path).await {
            Ok(content) => content,
            Err(StorageError::NotFound(_)) => return None,
            Err(e) => {
                warn!("Failed to read {}: {}", path, e);
                let known = self.folder_cache.get(folder).await;
                return known.map_or_else(|| Some(closed(true)), |known| known.metadata);
            }
        };
        let parsed = FolderFile::parse(&content)
            .and_then(|file| file.config().map(|config| (config, file.description)));
        match parsed {
            Ok((config, description_markdown)) => Some(FolderMetadata {
                config,
                description_markdown,
            }),
            Err(e) => {
                warn!("Closing folder '{folder}' to visitors, because {path} has an error: {e}");
                Some(closed(content.contains("hide_faces")))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_keep_everything_else() {
        let before = "+++\n# Ours\nastro = true\n\n[permissions]\npublic_role = \"none\"\n\n[[permissions.user_roles]]\nusername = \"ann\"\nroles = [\"viewer\"]\n\n[future]\nsetting = 1\n+++\n# Trip";
        let mut file = FolderFile::parse(before).unwrap();
        assert_eq!(file.content(), before);
        file.set_list("hidden_images", &["a.jpg".to_string()]);
        file.add_user_role("ann", "admin").unwrap();
        file.add_user_role("bob", "viewer").unwrap();

        let content = file.content();
        for kept in ["# Ours", "astro = true", "[future]\nsetting = 1", "# Trip"] {
            assert!(content.contains(kept), "{content}");
        }
        let config = FolderFile::parse(&content).unwrap().config().unwrap();
        assert_eq!(config.hidden_images, ["a.jpg"]);
        assert_eq!(config.permissions.public_role.as_deref(), Some("none"));
        let roles = |user| config.permissions.get_user_roles(user).unwrap().to_vec();
        assert_eq!(roles("ann"), ["viewer", "admin"]);
        assert_eq!(roles("bob"), ["viewer"]);
    }

    #[test]
    fn hide_faces_takes_all_its_forms() {
        use tenrankai_faces::{CoverStyle, HideFaces};
        let mosaic = FolderHideFaces::Settings(HideFaces {
            style: CoverStyle::Mosaic,
            check_first: true,
        });
        let mut file = FolderFile::parse(
            "+++\n[permissions]\npublic_role = \"none\"\n[hide_faces]\nstyle = \"mosaic\"\ncheck_first = true\n+++\n",
        )
        .unwrap();
        assert_eq!(file.config().unwrap().hide_faces, Some(mosaic.clone()));
        for setting in [
            Some(mosaic),
            Some(FolderHideFaces::Switch(true)),
            Some(FolderHideFaces::Switch(false)),
            None,
        ] {
            file.set_hide_faces(setting.as_ref());
            let config = FolderFile::parse(&file.content())
                .unwrap()
                .config()
                .unwrap();
            assert_eq!(config.hide_faces, setting);
            assert_eq!(config.permissions.public_role.as_deref(), Some("none"));
        }
    }

    #[test]
    fn a_description_never_becomes_settings() {
        let description = "+++\nhidden = true\n+++\nText";
        let file = FolderFile {
            description: description.to_string(),
            ..Default::default()
        };
        let read = FolderFile::parse(&file.content()).unwrap();
        assert!(!read.config().unwrap().hidden);
        assert_eq!(read.description, description);
    }
}
