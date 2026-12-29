//! Browser identities inside a single validated Windows Mint profile.
//! Control-protocol webcall stays a separate, explicitly enabled debugging
//! channel. The script relay can address only automation-owned pages.
mod events;

use sha2::{Digest as _, Sha256};

use super::*;
use crate::view::{browser, mint};

const SCRIPT: &str = "mint-agent:v1:";

pub(in crate::view) fn configure() {
	if std::env::var_os("TERN_MINT").is_none_or(|v| v != "1") {
		return;
	}
	let path = crate::mint_store::profile().ok().and_then(|p| {
		let dir = p.parent()?.join("WebView2");
		crate::mint_store::local(&dir).ok()?;
		Some(dir)
	});
	stencil_platform::set_webview_directory(path);
}

pub(in crate::view) fn automation_profile(name: Option<&str>) -> WebProfile {
	let scope = name.map_or_else(
		|| "default".to_owned(),
		|s| stencil_encoding::hex::encode(&Sha256::digest(s.as_bytes())),
	);
	WebProfile::Named(format!("{SCRIPT}{scope}"))
}

pub(in crate::view) fn automated(profile: &WebProfile) -> bool {
	matches!(profile,WebProfile::Named(s) if s.strip_prefix(SCRIPT).is_some_and(|key| key=="default" || (key.len()==64 && key.bytes().all(|c|c.is_ascii_hexdigit()))))
}

pub(super) fn valid(name: &str) -> bool {
	profile_name(name).is_some()
		&& name.len() <= 96
		&& !name
			.chars()
			.any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
}

pub(super) fn label(session: &Session, store: &Store) -> String {
	if automated(&store.profile()) {
		return tr!("stage.mint_web.agent").into_owned();
	}
	match store {
		Store::Shared => tr!("stage.mint_web.shared").into_owned(),
		Store::Private => tr!("stage.mint_web.private").into_owned(),
		Store::Agent | Store::Other(_) => tr!("stage.mint_web.legacy").into_owned(),
		_ => session.store_label(store),
	}
}

/// The fault belongs to the window, even if its page is paused or closed.
fn diagnostic(items: &mut Vec<MenuItem>, app: &Tern) {
	type Fault = Option<stencil_platform::WebFailure>;
	if app.ui.ext_ref::<Fault>().is_some_and(Option::is_some) {
		items.push(
			MenuItem::new(tr!("stage.mint_web.copy_failure"))
				.detail(tr!("stage.mint_web.failure_scope"))
				.on_click(|doc| {
					if let Some(failure) = doc.ext_ref::<Fault>().and_then(Option::as_ref) {
						doc.copy(failure.to_string());
						stencil_kit::toast_level(
							doc,
							stencil_kit::ToastLevel::Info,
							&tr!("stage.mint_web.failure_copied"),
							&tr!("stage.mint_web.failure_scope"),
						);
					}
				}),
		);
	}
}

pub(super) fn menu(app: &mut Tern, id: u64, chip: NodeId) {
	if !mint::enabled() {
		return;
	}
	let Some(current) = app.session.page_store(id) else {
		return;
	};
	let Some(view) = browser::web(app, id) else {
		return;
	};
	let page = view.page(&app.ui);
	let mut items = Vec::new();
	if app
		.session
		.pane(id)
		.and_then(crate::session::Pane::tabs)
		.is_some_and(|tabs| tabs.iter().any(|(_, page)| page.paused))
	{
		items.push(MenuItem::section(label(&app.session, &current)));
		items.push(MenuItem::new(tr!("stage.mint_web.resolve")).disabled(true));
		diagnostic(&mut items, app);
		menus::toggle_below(app, chip, items);
		return;
	}
	if automated(&current.profile()) {
		items.push(MenuItem::section(tr!("stage.mint_web.agent")));
		items.push(MenuItem::new(tr!("stage.mint_web.agent_only")).disabled(true));
	} else {
		items.push(MenuItem::section(tr!("stage.mint_web.scope")));
		for store in choices(&app.session, id, &current) {
			if store == Store::Agent && store != current {
				continue;
			}
			if let Store::Named(name) = &store
				&& !valid(name)
			{
				continue;
			}
			let mut item = MenuItem::new(label(&app.session, &store))
				.lead(icon(&store))
				.radio(store == current);
			item = match &store {
				Store::Private => item.detail(tr!("stage.mint_web.fresh")),
				Store::Repository { .. } => item.sub(tr!("stage.mint_web.repo")),
				Store::Session(_) => item.sub(tr!("stage.mint_web.session")),
				Store::Named(_) => item.sub(tr!("stage.mint_web.named")),
				Store::Shared => item.detail(tr!("stage.mint_web.upgrade")),
				_ => item,
			};
			let profile = store.profile();
			let old = current.clone();
			items.push(item.on_click(move |doc| {
				let (old, profile) = (old.clone(), profile.clone());
				super::super::defer(doc, move |app| {
					if app.session.page_store(id) == Some(old) {
						switch(app, id, profile);
					}
				});
			}));
		}
		items.push(
			MenuItem::new(tr!("stage.mint_web.new"))
				.lead(Icon::Plus)
				.on_click(move |doc| {
					super::super::defer(doc, move |app| menus::new_profile(app, id, chip))
				}),
		);
	}
	items.push(MenuItem::separator());
	diagnostic(&mut items, app);
	if let Some(page) = page
		&& !automated(&current.profile())
	{
		events::menu(&mut items, app, id, page, current.clone());
	}
	items.push(
		MenuItem::new(tr!("stage.mint_web.inspect"))
			.lead(Icon::Code)
			.sub("F12")
			.on_click(move |doc| {
				let current = current.clone();
				super::super::defer(doc, move |app| {
					if page.is_some()
						&& browser::web(app, id).and_then(|view| view.page(&app.ui)) == page
						&& app.session.page_store(id) == Some(current)
					{
						browser::with_web(app, id, |ui, view| view.inspect(ui));
					}
				});
			}),
	);
	menus::toggle_below(app, chip, items);
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn mint_webview_script_names_cannot_choose_human_stores() {
		for name in ["agent", "shared", "work", "folder:C:\\sample", "mint-agent:v1:default"] {
			let profile = automation_profile(Some(name));
			assert_ne!(profile, WebProfile::Named(name.into()));
			assert_ne!(profile, automation_profile(None));
			assert_eq!(profile, automation_profile(Some(name)));
			assert!(automated(&profile));
			let WebProfile::Named(key) = profile else {
				unreachable!()
			};
			assert!(!valid(&key));
		}
		assert!(!automated(&WebProfile::Default));
		assert!(!automated(&WebProfile::Private));
		assert!(!automated(&WebProfile::Named("agent".into())));
		assert!(!valid("mixed\u{202e}test"));
		assert!(valid("研发账号 A"));
	}
}
