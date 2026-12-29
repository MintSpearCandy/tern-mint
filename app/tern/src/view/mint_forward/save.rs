//! Persist only selected differences. The live helper never receives
//! a catalog or a password through this channel.
use super::*;
use crate::mint_store::rejoin::{Review, Ticket};

struct Change {
	before: Option<Forward>,
	after:  Option<Forward>,
}

fn socket(f: &Forward) -> (bool, u16) {
	(f.direction == "remote", f.listen)
}

impl Snapshot {
	pub(super) fn can_compare(&self) -> bool {
		self.dynamic_ready.is_some()
			&& self.remote_control
			&& self.error.is_none()
			&& self.rules.len() <= 8
			&& self.rules.iter().enumerate().all(|(i, row)| {
				let f = &row.rule;
				f.listen != 0
					&& !self.rules[..i].iter().any(|r| socket(&r.rule) == socket(f))
					&& match f.direction.as_str() {
						"remote" => {
							row.phase.as_deref() == Some("active")
								&& f.port != 0
								&& valid_host(&f.host)
								&& (!row.temporary || f.host == "127.0.0.1")
						},
						"dynamic" => {
							self.dynamic_ready == Some(true)
								&& f.port == 0
								&& f.host.is_empty()
								&& row.phase.is_none()
						},
						"local" => row.phase.is_none() && f.port != 0 && valid_host(&f.host),
						_ => false,
					}
			})
	}

	fn changes(&self, saved: &[Forward]) -> Vec<Change> {
		let mut out = Vec::new();
		for old in saved {
			let active = self
				.rules
				.iter()
				.find(|row| socket(&row.rule) == socket(old))
				.map(|r| &r.rule);
			// Skipping SOCKS at login is not a request to forget the rule.
			if active == Some(old)
				|| (active.is_none() && old.direction == "dynamic" && self.dynamic_ready != Some(true))
			{
				continue;
			}
			out.push(Change { before: Some(old.clone()), after: active.cloned() });
		}
		for row in &self.rules {
			if !saved.iter().any(|f| socket(f) == socket(&row.rule)) {
				out.push(Change { before: None, after: Some(row.rule.clone()) });
			}
		}
		out
	}
}

fn selected(saved: &[Forward], changes: &[Change], mask: u16) -> Vec<Forward> {
	let mut plan = saved.to_vec();
	for (i, c) in changes.iter().enumerate() {
		if mask & (1 << i) == 0 {
			continue;
		}
		match (&c.before, &c.after) {
			(Some(old), Some(new)) => {
				if let Some(row) = plan.iter_mut().find(|f| **f == *old) {
					*row = new.clone();
				}
			},
			(Some(old), None) => plan.retain(|f| f != old),
			(None, Some(new)) => plan.push(new.clone()),
			(None, None) => {},
		}
	}
	plan
}

struct Selection {
	snapshot: Rc<Snapshot>,
	review:   Review,
	choices:  Vec<Change>,
	mask:     Cell<u16>,
}

pub(super) struct Commit {
	selection: Rc<Selection>,
	rules:     Vec<Forward>,
}

impl Selection {
	fn matches(&self, snapshot: &Snapshot) -> bool {
		let e = &self.review.entry;
		snapshot.can_compare()
			&& self.snapshot.revision == snapshot.revision
			&& self.snapshot.dynamic_ready == snapshot.dynamic_ready
			&& e.user == snapshot.target.user
			&& e.host == snapshot.target.host
			&& e.port == snapshot.target.port
			&& self.snapshot.rules.len() == snapshot.rules.len()
			&& snapshot
				.rules
				.iter()
				.zip(&self.snapshot.rules)
				.all(|(a, b)| a.rule == b.rule && a.temporary == b.temporary)
	}
}

impl Panel {
	fn profile_error(&self, doc: &mut Document, message: &str) {
		self
			.h
			.set_body(doc, |doc, body| line(doc, body, "fw-error", message));
	}

	// File access and key parsing stay off the UI thread. Use the loading node
	// as the receiver lifetime so a closed dialog cannot re-open itself.
	fn task<T: Send + 'static>(
		self: &Rc<Self>,
		doc: &mut Document,
		run: impl FnOnce() -> Result<T, String> + Send + 'static,
		done: impl FnOnce(Rc<Self>, &mut Tern, T) + 'static,
	) {
		let p = self.clone();
		self.h.set_body(doc, |doc, body| {
			let label = node(doc, body, Tag::Div, "fw-info");
			let loading = doc.append_text(label, &tr!("projects.loading"));
			let (tx, rx) = flume::bounded(1);
			let mut callback = Some(done);
			let wake = doc.receive(label, rx, move |doc, result: Result<T, String>| {
				let Some(done) = callback.take() else { return };
				let p = p.clone();
				defer(doc, move |app| {
					if !p.h.is_open(&app.ui) {
						return;
					}
					if !p.current(app) {
						return unavailable(&mut app.ui, p.h);
					}
					match result {
						Ok(value) => done(p, app, value),
						Err(_) => p.profile_error(&mut app.ui, &tr!("mint_retain.stale")),
					}
				});
			});
			if stencil_thread::blocking::run(stencil_thread::Qos::User, move || {
				if tx.send(run()).is_ok() {
					wake.wake();
				}
			})
			.is_err()
			{
				doc.set_text(loading, &tr!("mint_retain.stale"));
				doc.add_class(label, "fw-error");
			}
		});
	}

	pub(super) fn choose(self: &Rc<Self>, doc: &mut Document, s: Rc<Snapshot>) {
		let p = self.clone();
		let foreground = doc.window_focused() && doc.top_layer() == Some(self.h.layer);
		defer(doc, move |app| {
			if !p.h.is_open(&app.ui) {
				return;
			}
			if !foreground || !p.authorized(app) || !s.can_compare() {
				return p.profile_error(&mut app.ui, &tr!("mint_forward.inactive"));
			}
			let Some(ticket) = app
				.session
				.focused()
				.and_then(|pane| pane.mint_channel.as_ref()?.rejoin.clone())
			else {
				return p.profile_error(&mut app.ui, &tr!("mint_retain.stale"));
			};
			p.task(
				&mut app.ui,
				move || ticket.review(),
				move |p, app, review| {
					let choices = s.changes(&review.entry.forwards);
					let choice = Rc::new(Selection { snapshot: s, review, choices, mask: Cell::new(0) });
					if !choice.matches(&choice.snapshot) || choice.choices.len() > 16 {
						return p.profile_error(&mut app.ui, &tr!("mint_retain.stale"));
					}
					p.select_changes(&mut app.ui, choice);
				},
			);
		});
	}

	fn select_changes(self: &Rc<Self>, doc: &mut Document, plan: Rc<Selection>) {
		self.h.set_body(doc, |doc, body| {
			line(doc, body, "fw-target", &plan.review.entry.name);
			let empty = plan.choices.is_empty();
			if empty {
				line(doc, body, "fw-no-changes", &tr!("mint_retain.same"));
			} else {
				line(doc, body, "fw-info", &tr!("mint_retain.choose"));
			}
			for (i, change) in plan.choices.iter().enumerate() {
				let row = node(doc, body, Tag::Div, "fw-choice fw-row");
				let label = node(doc, row, Tag::Div, "fw-desc");
				change.show(doc, label);
				let select = node(doc, row, Tag::Button, "btn sm ghost fw-select");
				let plan = plan.clone();
				let bit = 1u16 << i;
				let title = |active| {
					if active {
						tr!("mint_retain.selected")
					} else {
						tr!("mint_retain.select")
					}
				};
				let active = plan.mask.get() & bit != 0;
				doc.set_attr(select, "aria-pressed", if active { "true" } else { "false" });
				let caption = doc.append_text(select, &title(active));
				doc.on_event(select, EventKind::Click, move |doc, _| {
					let next = plan.mask.get() ^ bit;
					plan.mask.set(next);
					let on = next & bit != 0;
					doc.set_text(caption, &title(on));
					doc.set_attr(select, "aria-pressed", if on { "true" } else { "false" });
				});
			}
			let error = node(doc, body, Tag::Div, "fw-error");
			let notice = doc.append_text(error, "");
			let actions = node(doc, body, Tag::Div, "fw-actions");
			let p = self.clone();
			button(doc, actions, "fw-back ghost", &tr!("snips.back"), move |doc| {
				p.request(doc, json!({"op":"list"}));
			});
			if !empty {
				let p = self.clone();
				button(doc, actions, "fw-next accent", &tr!("mint_forward.review"), move |doc| {
					let rules = selected(&plan.review.entry.forwards, &plan.choices, plan.mask.get());
					if plan.mask.get() == 0 || rules.len() > 8 {
						doc.set_text(
							notice,
							&if rules.len() > 8 {
								tr!("mint_forward.limit")
							} else {
								tr!("mint_retain.pick")
							},
						);
						return;
					}
					p.confirm_changes(doc, plan.clone(), rules);
				});
			}
		});
	}

	fn confirm_changes(
		self: &Rc<Self>,
		doc: &mut Document,
		plan: Rc<Selection>,
		rules: Vec<Forward>,
	) {
		self.h.set_body(doc, |doc, body| {
			let e = &plan.review.entry;
			line(
				doc,
				body,
				"fw-target",
				&format!("{}  ·  {}@{}", e.name, e.user, endpoint(&e.host, e.port)),
			);
			line(doc, body, "fw-info", &tr!("mint_retain.next"));
			for (i, c) in plan.choices.iter().enumerate() {
				if plan.mask.get() & (1 << i) != 0 {
					let details = node(doc, body, Tag::Div, "fw-change");
					c.show(doc, details);
				}
			}
			if rules.iter().any(|f| f.direction == "dynamic") {
				line(doc, body, "fw-info", &tr!("mint_retain.password"));
			}
			let actions = node(doc, body, Tag::Div, "fw-actions");
			let (p, old) = (self.clone(), plan.clone());
			button(doc, actions, "fw-back ghost", &tr!("snips.back"), move |doc| {
				p.select_changes(doc, old.clone());
			});
			let p = self.clone();
			button(doc, actions, "fw-confirm-save accent", &tr!("mint_retain.save"), move |doc| {
				if !p.pending.get() && p.commit.borrow().is_none() {
					p.commit
						.replace(Some(Commit { selection: plan.clone(), rules: rules.clone() }));
					// Check the helper again after the user has reviewed every
					// difference. Never write on a late reply to an old request.
					p.request(doc, json!({"op":"list"}));
				}
			});
		});
	}

	pub(super) fn persist(self: &Rc<Self>, app: &mut Tern, s: Snapshot, commit: Commit) {
		let plan = commit.selection;
		if !self.authorized(app) || !plan.matches(&s) {
			return self.profile_error(&mut app.ui, &tr!("mint_retain.stale"));
		}
		let Some(pane) = app.session.focus_id() else {
			return;
		};
		let review = plan.review.clone();
		let rules = commit.rules;
		self.task(
			&mut app.ui,
			move || review.save_forwards(rules),
			move |p, app, new: Ticket| {
				// Only the shell that approved the changes may rejoin using the
				// new settings. Other launches retain their original proof.
				if let Some(channel) = app
					.session
					.pane_mut(pane)
					.and_then(|v| v.mint_channel.as_mut())
					&& channel.id == p.key
					&& channel.rejoin.is_some()
				{
					channel.rejoin = Some(new);
				}
				p.h.set_body(&mut app.ui, |doc, body| {
					line(doc, body, "fw-saved", &tr!("mint_retain.saved"));
					let actions = node(doc, body, Tag::Div, "fw-actions");
					let p = p.clone();
					button(doc, actions, "fw-back ghost", &tr!("snips.back"), move |doc| {
						p.request(doc, json!({"op":"list"}));
					});
				});
			},
		);
	}
}

impl Change {
	fn show(&self, doc: &mut Document, parent: NodeId) {
		if let Some(old) = &self.before {
			line(doc, parent, "fw-old", &format!("{}  {}", tr!("mint_retain.remove"), describe(old)));
		}
		if let Some(new) = &self.after {
			line(doc, parent, "fw-new", &format!("{}  {}", tr!("mint_retain.add"), describe(new)));
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn local(listen: u16) -> Forward {
		Forward { direction: "local".into(), listen, host: "localhost".into(), port: 22 }
	}
	fn snapshot(rules: Vec<Forward>) -> Snapshot {
		Snapshot {
			dynamic_ready:  Some(false),
			remote_control: true,
			event:          "forwards".into(),
			version:        1,
			revision:       1,
			target:         Endpoint { host: "localhost".into(), port: 22, user: "dev".into() },
			rules:          rules
				.into_iter()
				.map(|rule| Row { rule, temporary: true, phase: None })
				.collect(),
			error:          None,
		}
	}

	#[test]
	fn save_session_rules_preserves_skipped_and_unselected_listeners() {
		let socks = Forward { direction: "dynamic".into(), listen: 1080, ..Default::default() };
		let original = [socks.clone(), local(8000), local(8001)];
		let edited = Forward { port: 23, ..local(8001) };
		let s = snapshot(vec![edited.clone(), local(8100)]);
		assert!(s.can_compare());
		let c = s.changes(&original);
		assert_eq!(c.len(), 3);
		assert_eq!(selected(&original, &c, 0), original);
		assert_eq!(selected(&original, &c, 0b010), [socks.clone(), local(8000), edited.clone()]);
		assert_eq!(selected(&original, &c, 0b111), [socks.clone(), edited, local(8100)]);
		let replacing = snapshot(vec![local(1080)]);
		assert_eq!(selected(&original, &replacing.changes(&original), 1), [
			local(1080),
			local(8000),
			local(8001)
		]);
	}

	#[test]
	fn save_session_rules_requires_settled_and_supported_listeners() {
		assert!(!snapshot(vec![local(1000), local(1000)]).can_compare());
		let mut s = snapshot(vec![local(1000), Forward {
			direction: "remote".into(),
			host: "127.0.0.1".into(),
			..local(1000)
		}]);
		s.rules[1].phase = Some("opening".into());
		assert!(!s.can_compare());
		s.rules[1].phase = Some("active".into());
		assert!(s.can_compare());
		s.rules[1].rule.host = "example.org".into();
		assert!(!s.can_compare());
		s.rules.pop();
		s.dynamic_ready = None;
		assert!(!s.can_compare());
	}
}
