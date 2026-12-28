//! Saved connection profiles. Only a user selection opens a resource.

use std::{env, sync::LazyLock};

use super::Tern;
use crate::mint_store::Kind;

/// Only the dedicated Windows profile opts into the additional controls.
pub(crate) fn enabled() -> bool {
	static ENABLED: LazyLock<bool> = LazyLock::new(|| {
		env::var_os("TERN_MINT").is_some_and(|flag| flag == "1")
			&& [crate::settings::CONFIG_DIR_ENV, crate::daemon::SOCKET_ENV]
				.iter()
				.all(|name| env::var_os(name).is_some_and(|value| !value.is_empty()))
	});
	*ENABLED
}

/// Load once per opening. Filtering and selection use the same snapshot.
pub(crate) fn open(app: &mut Tern) {
	pick(app, super::mint_blocks::Target::capture(app));
}

pub(super) fn pick(app: &mut Tern, target: super::mint_blocks::Target) {
	if !enabled() {
		return;
	}
	match crate::mint_store::load() {
		Ok(mut entries) => {
			if let Some(kind) = target.kind {
				entries.retain(|entry| {
					entry.kind == kind
						|| (kind == Kind::Sftp
							&& entry.kind == Kind::Ssh
							&& !entry.password
							&& !entry.prompt)
				});
			}
			if entries.is_empty() {
				match target.kind {
					Some(kind @ (Kind::Tcp | Kind::Serial)) => target.temporary(app, kind),
					Some(kind) => super::prefs::new_mint(app, kind),
					None => super::prefs::open_mint(app, true),
				}
				return;
			}
			entries.sort_by(|a, b| (&a.group, &a.name, &a.id).cmp(&(&b.group, &b.name, &b.id)));
			super::picker::open_mint(app, entries, target);
		},
		Err(error) => stencil_kit::toast_level(
			&mut app.ui,
			stencil_kit::ToastLevel::Error,
			&stencil_i18n::tr!("core.commands.mint_connections"),
			&error,
		),
	}
}
