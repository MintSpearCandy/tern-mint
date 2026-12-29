//! Launch only on an explicit, current review. The terminal is the owner;
//! the service view observes the pane and never signals its PID.
use super::*;
use crate::{
	mint_store::projects::{Identity, Launch},
	session::{
		Session,
		mint_keep::{self, Purpose},
	},
};

fn live(s: &Session, purpose: Purpose) -> Option<u64> {
	s.panes
		.iter()
		.find(|p| {
			p.mint_purpose == Some(purpose)
				&& p.body.is_program()
				&& p.error.is_none()
				&& p.exited.is_none()
		})
		.map(|p| p.id)
}

pub(super) fn occupied(s: &Session, name: &str) -> bool {
	live(s, Purpose::service(name)).is_some()
}

#[derive(Clone, Copy)]
pub(super) struct Controls {
	background: Option<[NodeId; 2]>,
	run:        NodeId,
	show:       NodeId,
	owner:      Option<u64>,
}

impl Watch {
	pub(super) fn session_controls(
		self: &Rc<Self>,
		doc: &mut Document,
		background: Option<[NodeId; 2]>,
	) {
		let w = self.clone();
		let run =
			button(doc, self.actions, "ms-session", &tr!("mint_services.session"), None, move |app| {
				w.review(app)
			});
		if background.is_none() {
			doc.add_class(run, "accent");
		}
		let w = self.clone();
		let show = button(
			doc,
			self.actions,
			"ms-show-session",
			&tr!("mint_services.show_session"),
			None,
			move |app| {
				let s = &mut app.session;
				if let Some(id) = w.controls.get().and_then(|c| c.owner)
					&& live(s, w.purpose) == Some(id)
					&& s.tab_of(id).is_some()
					&& let Some(space) = s.pane_space(id)
				{
					s.switch_space(space);
					s.focus(id);
					app.render();
				} else {
					w.panel.message(&mut app.ui, &tr!("mint_services.locate"));
				}
			},
		);
		doc.add_class(show, "ms-hidden");
		self
			.controls
			.set(Some(Controls { background, run, show, owner: None }));
	}

	pub(super) fn sync_session(&self, doc: &mut Document, s: &Session) {
		let Some(mut controls) = self.controls.get() else {
			return;
		};
		let owner = live(s, self.purpose);
		if controls.owner != owner {
			controls.owner = owner;
			if let Some(buttons) = controls.background {
				for b in buttons {
					doc.toggle_class(b, "ms-hidden", owner.is_some());
				}
			} else {
				let status = if owner.is_some() {
					tr!("mint_services.wsl_active")
				} else {
					tr!("mint_services.wsl_ready")
				};
				doc.set_text(self.status, &status);
			}
			doc.toggle_class(controls.run, "ms-hidden", owner.is_some());
			doc.toggle_class(controls.show, "ms-hidden", owner.is_none());
			self.controls.set(Some(controls));
		}
	}

	fn target(&self, app: &Tern) -> Option<Identity> {
		let s = &app.session;
		let target = Identity::capture(s)?;
		(self.panel.current(app)
			&& app.ui.contains(self.page)
			&& self.item.spec.name == *self.panel.selected.borrow()
			&& !target.locked
			&& !mint_keep::reserved(&target.name)
			&& s.project_ready()
			&& live(s, self.purpose).is_none())
		.then_some(target)
	}

	fn review(self: &Rc<Self>, app: &mut Tern) {
		let Some(target) = self.target(app) else {
			self
				.panel
				.message(&mut app.ui, &tr!("mint_services.local_only"));
			return;
		};
		let Some(snap) = self.last.borrow().clone() else {
			return;
		};
		let item = self.item.clone();
		let w = self.clone();
		self.panel.work(
			app,
			move || services::session_plan(&item, &snap).map(|plan| (snap, plan)),
			move |panel, app, (snap, plan)| {
				if w.target(app).as_ref() != Some(&target) {
					panel.message(&mut app.ui, &tr!("mint_services.stale"));
					return;
				}
				let detail = if w.item.spec.distro.is_some() {
					format!(
						"{}\n{}\n\n{}",
						description(&w.item.spec),
						target.name,
						tr!("mint_services.wsl_confirm")
					)
				} else {
					let mut detail = format!(
						"{} · {}\n{}\n{}",
						w.item.spec.name,
						target.name,
						command(&w.item.spec),
						plan.root.display()
					);
					if let Some(port) = w.item.spec.port {
						detail.push_str(&format!("\nTCP {port}"));
					}
					detail.push_str(&format!("\n\n{}", tr!("mint_services.session_hint")));
					detail
				};
				ask(app, &tr!("mint_services.run_session"), &detail, move |app| {
					w.start_session(app, target, snap, plan)
				});
			},
		);
	}

	fn start_session(
		self: &Rc<Self>,
		app: &mut Tern,
		target: Identity,
		snap: Snapshot,
		plan: Launch,
	) {
		if self.target(app).as_ref() != Some(&target) {
			self.panel.message(&mut app.ui, &tr!("mint_services.stale"));
			return;
		}
		let item = self.item.clone();
		let w = self.clone();
		self.panel.work(
			app,
			move || {
				if services::session_plan(&item, &snap)? != plan {
					return Err(tr!("mint_services.stale").into_owned());
				}
				let args = plan.encode()?;
				Ok((plan.root, args))
			},
			move |panel, app, (root, args)| {
				let mut title = format!("{} · {}", tr!("mint_services.temporary"), w.item.spec.name);
				if let Some(distro) = &w.item.spec.distro {
					title.push_str(&format!(" · WSL · {distro}"));
				}
				if w.target(app).as_ref() != Some(&target)
					|| !app
						.session
						.project_open(&target, false, root, Some((title, args, w.purpose)))
				{
					panel.message(&mut app.ui, &tr!("mint_services.stale"));
				}
				app.render();
			},
		);
	}
}
