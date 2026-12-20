#![allow(dead_code)] // Full config resolution and credential validation implemented in Commit 2.

use std::path::PathBuf;

pub const DEFAULT_BASE_URL: &str = "https://camino.instructure.com";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AuthMode {
    #[default]
    Pat,
    SessionCookie,
}

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub base_url: String,
    pub auth_mode: AuthMode,
    pub download_dir: Option<PathBuf>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            base_url: DEFAULT_BASE_URL.to_owned(),
            auth_mode: AuthMode::Pat,
            download_dir: None,
        }
    }
}
