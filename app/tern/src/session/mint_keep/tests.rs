//! No wake, process launch, user profile, clipboard or network. Only the
//! liveness probe is substituted. The real session and store handle moves.
use std::time::{Duration, UNIX_EPOCH};

use super::*;
use crate::{layout::Axis, settings::Settings};

fn process(s: &Session, id: u64) -> Option<Process> {
	let p = s.pane(id)?;
	(!p.hibernated && p.exited.is_none())
		.then_some(Process { pid: u32::try_from(id).ok()?, started: UNIX_EPOCH })
}

fn fixture() -> (tempfile::TempDir, Shelf, Session) {
	let root = tempfile::tempdir().unwrap();
	let s = Session::new(Settings::default(), root.path().to_owned(), true);
	let shelf = Shelf { path: root.path().join("shelf.json"), probe: process };
	(root, shelf, s)
}

#[test]
fn splits_survive_origin_close_and_return_to_the_exact_destination() {
	let (_root, shelf, mut s) = fixture();
	let home = s.space;
	let sibling = s.focus_id().unwrap();
	s.split(Axis::Row);
	let pane = s.focus_id().unwrap();
	s.pane_mut(pane).unwrap().title = "synthetic".into();
	let first = s.new_space(Some("Lab".to_owned()));
	let second = s.new_space(Some("Lab".to_owned()));
	s.switch_space(home);
	let old = shelf.capture(&s, pane).unwrap();
	shelf.retain(&mut s, &old).unwrap();
	assert_eq!(s.pane_space(sibling), Some(home));
	assert!(shelf.retain(&mut s, &old).is_err());
	s.close_space(home);
	let ticket = shelf.list(&s).unwrap().entries.pop().unwrap();
	assert_eq!(ticket.process, old.process);
	let targets = destinations(&s, &ticket);
	assert_eq!(targets.len(), 2);
	let target = targets.iter().find(|t| t.id == second).unwrap();
	shelf.transfer(&mut s, &ticket, target).unwrap();
	assert_eq!(s.pane_space(pane), Some(second));
	assert_eq!(s.space, second);
	assert_eq!(s.focus_id(), Some(pane));
	assert_eq!(s.pane(pane).unwrap().title, "synthetic");
	assert!(shelf.list(&s).unwrap().entries.is_empty());
	assert!(shelf.transfer(&mut s, &ticket, target).is_err());
	let exact = Destination::from(s.space_of(first).unwrap());
	let moved = shelf.capture(&s, pane).unwrap();
	shelf.transfer(&mut s, &moved, &exact).unwrap();
	assert_eq!(s.pane_space(pane), Some(first));
}

#[test]
fn foreign_session_and_unregistered_panes_are_never_adopted() {
	let (_root, shelf, mut s) = fixture();
	let pane = s.focus_id().unwrap();
	let foreign = s.new_space(Some("mint-kept".into()));
	let other = s.focus_id().unwrap();
	let ticket = shelf.capture(&s, pane).unwrap();
	assert!(shelf.retain(&mut s, &ticket).is_err());
	assert!(shelf.capture(&s, other).is_err());
	assert!(!shelf.path.exists());
	s.rename_space(foreign, "Mint-Retained".into());
	assert!(shelf.capture(&s, other).is_err());
	shelf.retain(&mut s, &ticket).unwrap();
	let held = s.pane_space(pane).unwrap();
	assert!(s.move_pane_to_space(other, held));
	assert_eq!(shelf.list(&s).unwrap().entries.len(), 1);
	assert!(shelf.capture(&s, other).is_err());
	s.rename_space(held, "other".into());
	assert!(shelf.list(&s).is_err());
	assert!(shelf.capture(&s, pane).is_err());
	s.rename_space(held, NAME.into());
	s.spaces.iter_mut().find(|sp| sp.id == held).unwrap().key = webdata::space_key();
	assert!(shelf.list(&s).is_err());
	assert!(shelf.capture(&s, pane).is_err());
}

#[test]
fn reused_pid_changed_target_and_sleep_cannot_redirect_a_move() {
	let (_root, mut shelf, mut s) = fixture();
	let pane = s.focus_id().unwrap();
	let ticket = shelf.capture(&s, pane).unwrap();
	let dest = ticket.source.clone();
	shelf.retain(&mut s, &ticket).unwrap();
	let kept = shelf.capture(&s, pane).unwrap();
	s.set_locked(dest.id, true);
	assert!(shelf.transfer(&mut s, &kept, &dest).is_err());
	s.set_locked(dest.id, false);
	s.rename_space(dest.id, "other".into());
	assert!(shelf.transfer(&mut s, &kept, &dest).is_err());
	let current = Destination::from(s.space_of(dest.id).unwrap());
	s.pane_mut(pane).unwrap().hibernated = true;
	assert_eq!(shelf.list(&s).unwrap().unavailable, 1);
	assert!(shelf.transfer(&mut s, &kept, &current).is_err());
	s.pane_mut(pane).unwrap().hibernated = false;
	shelf.probe =
		|s, id| Some(Process { started: UNIX_EPOCH + Duration::from_secs(10), ..process(s, id)? });
	assert!(shelf.list(&s).unwrap().entries.is_empty());
	assert!(shelf.capture(&s, pane).is_err());
	assert!(shelf.transfer(&mut s, &kept, &current).is_err());
	assert_eq!(s.pane_space(pane), Some(kept.source.id));
}

#[test]
fn unsupported_sources_and_corrupt_store_do_not_change_the_session() {
	let (_root, shelf, mut s) = fixture();
	let pane = s.focus_id().unwrap();
	assert!(live(&s, pane).is_none());
	let ticket = shelf.capture(&s, pane).unwrap();
	s.pane_mut(pane).unwrap().end_on_success = true;
	assert!(shelf.retain(&mut s, &ticket).is_err());
	s.pane_mut(pane).unwrap().end_on_success = false;
	s.set_locked(ticket.source.id, true);
	assert!(shelf.retain(&mut s, &ticket).is_err());
	s.set_locked(ticket.source.id, false);
	std::fs::write(&shelf.path, b"invalid").unwrap();
	assert!(shelf.retain(&mut s, &ticket).is_err());
	assert_eq!(std::fs::read(&shelf.path).unwrap(), b"invalid");
	assert_eq!(s.spaces.len(), 1);
	assert_eq!(s.focus_id(), Some(pane));
}
