//! One connection used since launch.

use std::path::PathBuf;

use gpui::Context;
use trlui_db::model::ConnectionConfig;

pub struct DbSession {
    pub(super) config: ConnectionConfig,
    pub(super) tmp_dir: PathBuf,
}

impl DbSession {
    pub fn new(config: ConnectionConfig, tmp_dir: PathBuf, _cx: &mut Context<Self>) -> Self {
        Self { config, tmp_dir }
    }
}
