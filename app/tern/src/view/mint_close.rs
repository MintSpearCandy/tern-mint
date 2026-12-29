//! A close confirmation belongs to specific live blocks and transfers.
//! This is only a view of existing owners. Holding it does not keep a PTY,
//! an SSH session, a file view, or any observer alive.
use stencil_i18n::tr;
use stencil_kit::ToastLevel;

use super::{
	Tern,
	guard::{self, Target},
};
use crate::session::mint_keep::Purpose;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Owner {
	pane:    u64,
	space:   Option<u64>,
	pid:     Option<u32>,
	purpose: Option<Purpose>,
	channel: Option<(String, &'static str)>,
	copy:    Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Plan {
	owners: Vec<Owner>,
}

impl Plan {
	pub(super) fn for_targets(app: &Tern, targets: &[Target]) -> Self {
		if !super::mint::enabled() {
			return Self::default();
		}
		Self::capture(app, targets)
	}

	fn capture(app: &Tern, targets: &[Target]) -> Self {
		let s = &app.session;
		let mut ids = Vec::new();
		for &target in targets {
			ids.extend(guard::blocks(app, target));
			for space in &s.spaces {
				if matches!(target, Target::Window) || target == Target::Space(space.id) {
					ids.extend(space.park.cards());
				}
			}
		}
		ids.sort_unstable();
		ids.dedup();
		let owners = ids
			.into_iter()
			.filter_map(|id| {
				let pane = s.pane(id)?;
				if !pane.body.is_program() || pane.error.is_some() || pane.exited.is_some() {
					return None;
				}
				// A pinned SFTP block is only a viewer. The SSH terminal holds
				// the channel even when the foreground file page is hidden.
				let channel = pane.mint_channel.as_ref().map(|c| (c.id.clone(), c.kind));
				let copy = channel
					.as_ref()
					.and_then(|(key, _)| app.mint_files.copy_ticket(key, id));
				Some(Owner {
					pane: id,
					space: s.pane_space(id),
					pid: s.local_child_pid(pane),
					purpose: pane.mint_purpose,
					channel,
					copy,
				})
			})
			.collect();
		Self { owners }
	}

	/// Fast path for ordinary closes, without scanning all panes on each one.
	pub(super) fn interrupts_copy(app: &Tern, targets: &[Target]) -> bool {
		app.mint_files.copying() && Self::for_targets(app, targets).copying()
	}

	pub(super) fn interrupts_service(app: &Tern, targets: &[Target]) -> bool {
		super::mint::enabled()
			&& app
				.session
				.panes
				.iter()
				.any(|p| matches!(p.mint_purpose, Some(Purpose::Service(_))))
			&& Self::for_targets(app, targets).services().next().is_some()
	}

	pub(super) fn services(&self) -> impl Iterator<Item = u64> + '_ {
		self
			.owners
			.iter()
			.filter(|o| matches!(o.purpose, Some(Purpose::Service(_))))
			.map(|o| o.pane)
	}

	pub(super) fn keep_candidate(&self) -> Option<u64> {
		let mut services = self.services();
		let id = services.next()?;
		services.next().is_none().then_some(id)
	}

	pub(super) fn copying(&self) -> bool {
		self.owners.iter().any(|o| o.copy.is_some())
	}

	/// Keep the established close policy for an idle or ordinary terminal.
	/// Never include titles, commands, paths or destination details.
	pub(super) fn details(&self, out: &mut Vec<String>) {
		let mut ssh = 0usize;
		let mut devices = 0usize;
		let mut tasks = 0usize;
		let mut builds = 0usize;
		let mut transfers = 0usize;
		for o in &self.owners {
			match o.channel.as_ref().map(|c| c.1) {
				Some("files") => ssh += 1,
				Some("debug") => devices += 1,
				_ => {},
			}
			match o.purpose {
				Some(Purpose::Build) => builds += 1,
				Some(Purpose::Task) => tasks += 1,
				_ => {},
			}
			transfers += usize::from(o.copy.is_some());
		}
		let mut types = Vec::new();
		if ssh > 0 {
			types.push(tr!("mint_close.ssh", n = ssh));
		}
		if devices > 0 {
			types.push(tr!("mint_close.devices", n = devices));
		}
		if tasks > 0 {
			types.push(tr!("mint_close.tasks", n = tasks));
		}
		if builds > 0 {
			types.push(tr!("mint_close.builds", n = builds));
		}
		let services = self.services().count();
		if services > 0 {
			types.push(tr!("mint_services.service_count", n = services));
		}
		if !types.is_empty() {
			out.push(types.join(" · "));
		}
		if builds > 0 {
			out.push(tr!("mint_close.remote").into_owned());
		}
		if transfers > 0 {
			out.push(tr!("mint_close.transfer", n = transfers));
		}
	}

	pub(super) fn accept(&self, app: &mut Tern, targets: &[Target]) -> bool {
		if *self == Self::for_targets(app, targets) {
			return true;
		}
		changed(app);
		false
	}
}

pub(super) fn changed(app: &mut Tern) {
	stencil_kit::toast_level(
		&mut app.ui,
		ToastLevel::Error,
		&tr!("mint_close.title"),
		&tr!("mint_close.changed"),
	);
	app.render();
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{mint_channel::Launch, session::Session, settings::Settings};

	fn app() -> Tern {
		let settings = Settings { shell: "/bin/sh".into(), ..Default::default() };
		Tern::new(Session::new(settings, std::env::temp_dir(), true))
	}

	#[test]
	fn replacement_and_intervening_launch_invalidate_the_review() {
		let mut app = app();
		let id = app.session.focus_id().unwrap();
		let target = Target::Pane(id);
		let all = Target::Space(app.session.space);
		let tab = Target::Tab(app.session.tab().unwrap().id);
		let before = Plan::capture(&app, &[target]);
		assert_eq!(before.owners.len(), 1);
		app.session.pane_mut(id).unwrap().mint_channel = Some(Launch {
			kind:          "files",
			shell:         true,
			id:            "first".into(),
			title:         "test".into(),
			login:         None,
			quick_address: Some("private".into()),
			rejoin:        None,
		});
		let live = Plan::capture(&app, &[target]);
		assert_ne!(before, live);
		assert_eq!(live, Plan::capture(&app, &[target, all, tab]));
		app.session.new_tab();
		assert_eq!(live, Plan::capture(&app, &[tab]));
		assert_ne!(live, Plan::capture(&app, &[all]));
		app.session
			.pane_mut(id)
			.unwrap()
			.mint_channel
			.as_mut()
			.unwrap()
			.id = "replacement".into();
		assert_ne!(live, Plan::capture(&app, &[tab]));
	}

	#[test]
	fn mint_session_service_review_follows_live_owner_only() {
		let mut app = app();
		let id = app.session.focus_id().unwrap();
		let all = Target::Space(app.session.space);
		app.session.pane_mut(id).unwrap().mint_purpose = Some(Purpose::service("api"));
		let one = Plan::capture(&app, &[all, Target::Pane(id)]);
		assert_eq!(one.keep_candidate(), Some(id));
		app.session.new_tab();
		let other = app.session.focus_id().unwrap();
		assert_eq!(
			Plan::capture(&app, &[Target::Pane(other)])
				.services()
				.count(),
			0
		);
		app.session.pane_mut(other).unwrap().mint_purpose = Some(Purpose::service("app"));
		let both = Plan::capture(&app, &[all]);
		assert_eq!(both.services().count(), 2);
		assert_eq!(both.keep_candidate(), None);
		app.session.pane_mut(id).unwrap().mint_purpose = None;
		assert_ne!(both, Plan::capture(&app, &[all]));
		assert_eq!(Plan::capture(&app, &[all]).keep_candidate(), Some(other));
	}

	#[test]
	fn transfer_change_and_task_origin_affect_only_their_plan() {
		let app = app();
		let mut plan = Plan::capture(&app, &[Target::Window]);
		assert!(!plan.copying());
		let empty = plan.clone();
		plan.owners[0].purpose = Some(Purpose::Build);
		assert_ne!(plan, empty);
		plan.owners[0].copy = Some(7);
		let approved = plan.clone();
		assert!(approved.copying());
		plan.owners[0].copy = Some(8);
		assert_ne!(approved, plan);
		plan.owners[0].copy = None;
		assert_ne!(approved, plan);
		plan.owners[0].pid = Some(92);
		assert_ne!(empty, plan);
	}
}
