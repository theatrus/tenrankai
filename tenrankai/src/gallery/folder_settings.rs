//! Settings of a gallery that a folder can change for itself and the folders
//! below it.

use super::core::parent_folder;
use super::{CachedFolderMetadata, FolderConfig, Gallery};
use crate::storage::StorageEntry;
use std::collections::HashMap;
use tenrankai_faces::HideFaces;

/// What one folder says. None: as the folder above it, or the gallery.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct FolderSettings {
    hide_faces: Option<Option<HideFaces>>,
    show_raw: Option<bool>,
    edited_view: Option<bool>,
    link_exports: Option<bool>,
    apply_raw_edits: Option<bool>,
    raw_processor: Option<bool>,
    raw_processor_cameras: Option<Vec<String>>,
}

impl From<&FolderConfig> for FolderSettings {
    fn from(config: &FolderConfig) -> Self {
        Self {
            hide_faces: config.hide_faces.as_ref().map(|faces| faces.settings()),
            show_raw: config.show_raw,
            edited_view: config.edited_view,
            link_exports: config.link_exports,
            apply_raw_edits: config.apply_raw_edits,
            raw_processor: config.raw_processor,
            raw_processor_cameras: config.raw_processor_cameras.clone(),
        }
    }
}

impl Gallery {
    /// Call this whenever the settings of folders may have changed, before
    /// images are served with them.
    pub(crate) fn set_folder_settings<'a>(
        &self,
        folders: impl Iterator<Item = (&'a String, &'a FolderConfig)>,
    ) {
        let settings = folders
            .map(|(folder, config)| (folder.clone(), FolderSettings::from(config)))
            .filter(|(_, settings)| *settings != FolderSettings::default())
            .collect();
        *self
            .folder_settings
            .write()
            .unwrap_or_else(|e| e.into_inner()) = settings;
    }

    pub(crate) fn set_folder_settings_from<'a>(
        &self,
        folders: impl Iterator<Item = (&'a String, &'a CachedFolderMetadata)>,
    ) {
        self.set_folder_settings(folders.filter_map(|(folder, cached)| {
            let metadata = cached.metadata.as_ref()?;
            Some((folder, &metadata.config))
        }));
    }

    /// Read the settings of all folders among these files.
    pub(crate) async fn read_folder_settings(&self, entries: &[StorageEntry]) {
        let mut configs = HashMap::new();
        for entry in entries.iter().filter(|entry| !entry.is_dir) {
            let folder = match entry.path.rsplit_once('/') {
                Some((folder, "_folder.md")) => folder,
                None if entry.path == "_folder.md" => "",
                _ => continue,
            };
            if let Some(metadata) = self.read_folder_metadata_from_storage(folder).await {
                configs.insert(folder.to_string(), metadata.config);
            }
        }
        self.set_folder_settings(configs.iter());
    }

    /// The setting of a folder, or of the nearest one above it that has it
    fn folder_setting<T>(
        &self,
        folder: &str,
        setting: impl Fn(&FolderSettings) -> Option<T>,
    ) -> Option<T> {
        let settings = self
            .folder_settings
            .read()
            .unwrap_or_else(|e| e.into_inner());
        if settings.is_empty() {
            return None;
        }
        let mut folder = folder.trim_matches('/');
        loop {
            if let Some(found) = settings.get(folder).and_then(&setting) {
                return Some(found);
            }
            if folder.is_empty() {
                return None;
            }
            folder = parent_folder(folder);
        }
    }

    /// How to hide the faces of images in a folder
    pub(crate) fn hide_faces_in(&self, folder: &str) -> Option<HideFaces> {
        self.folder_setting(folder, |settings| settings.hide_faces.clone())
            .unwrap_or_else(|| self.config.hide_faces.clone())
    }

    pub(crate) fn show_raw_in(&self, folder: &str) -> bool {
        self.folder_setting(folder, |settings| settings.show_raw)
            .unwrap_or(self.config.show_raw)
    }

    fn any_folder(&self, setting: impl Fn(&FolderSettings) -> Option<bool>) -> bool {
        self.folder_settings
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .any(|settings| setting(settings) == Some(true))
    }

    pub(crate) fn shows_raw_anywhere(&self) -> bool {
        self.config.show_raw || self.any_folder(|settings| settings.show_raw)
    }

    pub(crate) fn link_exports_in(&self, folder: &str) -> bool {
        self.folder_setting(folder, |settings| settings.link_exports)
            .unwrap_or(self.config.link_exports)
    }

    pub(crate) fn links_exports_anywhere(&self) -> bool {
        self.config.link_exports || self.any_folder(|settings| settings.link_exports)
    }

    pub(crate) fn apply_raw_edits_in(&self, folder: &str) -> bool {
        self.folder_setting(folder, |settings| settings.apply_raw_edits)
            .unwrap_or(self.config.apply_raw_edits)
    }

    pub(crate) fn raw_processor_in(&self, folder: &str) -> bool {
        self.folder_setting(folder, |settings| settings.raw_processor)
            .unwrap_or(self.config.raw_processor)
    }

    pub(crate) fn raw_processor_cameras_in(&self, folder: &str) -> Vec<String> {
        self.folder_setting(folder, |settings| settings.raw_processor_cameras.clone())
            .unwrap_or_else(|| self.config.raw_processor_cameras.clone())
    }

    pub(crate) fn edited_view_in(&self, folder: &str) -> bool {
        self.folder_setting(folder, |settings| settings.edited_view)
            .unwrap_or(self.config.edited_view)
    }
}
