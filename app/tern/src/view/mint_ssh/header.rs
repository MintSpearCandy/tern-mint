use stencil_ui::ui;
use tern_icons::Icon;

use super::*;

#[derive(Clone, Copy)]
enum Action {
	Files,
	Forward,
	Retry,
	Inspect,
	Save,
}

fn invoke(doc: &mut Document, owner: Owner, action: Action) {
	defer(doc, move |app| {
		if !owner.select(app) {
			return;
		}
		match action {
			Action::Retry => {
				retry::intercept(app, owner.pane);
			},
			Action::Save => mint_channels::save_quick(app),
			Action::Inspect => mint_channels::inspect(app),
			Action::Files => mint_files::open(app),
			Action::Forward => super::super::mint_forward::open(app),
		}
	});
}

pub(in crate::view) fn render(
	doc: &mut Document,
	bar: NodeId,
	id: u64,
	c: &Launch,
	title: &str,
	ended: bool,
	restarting: bool,
) {
	let owner = Owner::new(id, c);
	let (tone, caption) = status(c, ended, restarting);
	let files = c.kind == "files";
	let ready = !ended && !restarting && c.login.as_ref().is_none_or(|l| l.ready());
	let endpoint = c
		.login
		.as_ref()
		.map(|l| l.endpoint.as_str())
		.filter(|s| !s.is_empty())
		.unwrap_or(title);
	let mut actions = Vec::with_capacity(4);
	if files && !restarting && (ended || ready) && retry::can_retry(c) {
		actions.push((Action::Retry, "mint-reconnect", Icon::Refresh, tr!("mint_ssh.reconnect")));
	}
	if ready && files {
		actions.push((Action::Files, "mint-files", Icon::FolderOpen, tr!("mint_files.title")));
		if c.shell {
			actions.push((Action::Forward, "mint-forward", Icon::Plug, tr!("mint_forward.title")));
		}
	}
	if ready && !files {
		actions.push((Action::Inspect, "mint-debug", Icon::Activity, tr!("mint_debug.title")));
	}
	if ready && c.quick_address.is_some() {
		actions.push((Action::Save, "mint-save-quick", Icon::Save, tr!("mint_quick.save")));
	}
	ui!(patch doc,bar=>
		 <span class="tn-conn-toolbar">
			  <span class="tn-conn-status" data-role="mint-ssh-status" class:online={tone=="online"} class:failed={tone=="failed"}
					class:pending={tone=="pending"} title={caption.as_ref()} aria-label={caption.as_ref()} role="status">
					<span class="tn-conn-dot"/>
			  </span>
			  <span class="tn-conn-endpoint" title={endpoint}>{endpoint}</span>
			  for (action,role,icon,hint,owner) in actions.into_iter().map(|(a,r,i,h)|(a,r,i,h,owner.clone())), key=role {
					<button class="icon-btn tn-conn-action" data-role={role} title={hint.as_ref()} aria-label={hint.as_ref()}
						 on:pointerdown={|_,ev|ev.stop()} on:dblclick={|_,ev|ev.stop()}
						 on:click={move |doc,_|invoke(doc,owner.clone(),action)}>
						 <i:{icon}/>
						 if matches!(action,Action::Files){ <span class="tn-conn-action-label">"SFTP"</span> }
						 if matches!(action,Action::Forward){ <span class="tn-conn-action-wide">{tr!("mint_ssh.ports")}</span> }
						 if matches!(action,Action::Retry){ <span class="tn-conn-action-wide">{tr!("mint_ssh.short_retry")}</span> }
					</button>
			  }
		 </span>
	);
}
