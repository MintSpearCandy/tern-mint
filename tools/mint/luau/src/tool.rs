//! A private RPC client for a single reviewed Surface action.
//! No path is resolved and no script-controlled output is written directly.
use std::io::{BufRead, Write};

use serde::{Deserialize, Serialize};

use super::*;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Reference {
	v:      u8,
	action: String,
	args:   Vec<(String, String)>,
}

// Return an ordinary result. The trusted desktop resolves the reference against
// its own library only when a person explicitly opens the review.
fn propose(_: &Lua, (raw, values): (Value, mlua::Table)) -> Result<String> {
	let raw = text(raw, 4096)?;
	if raw.len() > 4096 {
		return Err(invalid());
	}
	let mut item: Reference = serde_json::from_str(&raw).map_err(|_| invalid())?;
	if item.v != 1
		|| item.action.len() != 64
		|| !item
			.action
			.bytes()
			.all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
		|| item.args.len() > 8
	{
		return Err(invalid());
	}
	let mut input = std::collections::BTreeMap::new();
	for pair in values.pairs::<Value, Value>() {
		if input.len() >= item.args.len() {
			return Err(invalid());
		}
		let (k, v) = pair?;
		let key = text(k, 64)?;
		if !key
			.chars()
			.all(|c| c.is_alphanumeric() || "_.-".contains(c))
		{
			return Err(invalid());
		}
		input.insert(key, text(v, 512)?);
	}
	for (key, value) in &mut item.args {
		if !value.is_empty() {
			return Err(invalid());
		}
		*value = input.remove(key).ok_or_else(invalid)?;
	}
	if !input.is_empty() {
		return Err(invalid());
	}
	let result = format!("mint-action:{}", serde_json::to_string(&item).map_err(|_| invalid())?);
	if result.chars().count() > 512 {
		return Err(invalid());
	}
	Ok(result)
}

fn invalid() -> Error {
	Error::runtime("Invalid tool message")
}

fn read(limit: u64) -> Result<Json> {
	let mut line = Vec::new();
	std::io::stdin()
		.lock()
		.take(limit + 1)
		.read_until(b'\n', &mut line)?;
	if line.last() != Some(&b'\n') || line.len() as u64 > limit {
		return Err(invalid());
	}
	serde_json::from_slice(&line).map_err(|_| invalid())
}

fn exchange(msg: &str) -> Result<Json> {
	let mut out = std::io::stdout().lock();
	writeln!(out, "{msg}")?;
	out.flush()?;
	read(4096)
}

type Exchange = dyn FnMut(&str) -> Result<Json>;

struct Channel {
	display:   bool,
	choose:    bool,
	form:      bool,
	view:      bool,
	finished:  bool,
	id:        u32,
	questions: u8,
	wait:      Rc<RefCell<Duration>>,
	exchange:  Box<Exchange>,
}

impl Default for Channel {
	fn default() -> Self {
		Self {
			display:   false,
			choose:    false,
			form:      false,
			view:      false,
			finished:  false,
			id:        0,
			questions: 0,
			wait:      Rc::default(),
			exchange:  Box::new(exchange),
		}
	}
}

impl Channel {
	fn grant(&mut self, grant: &Json) {
		self.display = grant["display_version"] == 1;
		self.choose = grant["choose_version"] == 1;
		self.form = grant["form_version"].as_u64() == Some(1);
		self.view = grant["view_version"].as_u64() == Some(1);
	}

	fn question(&mut self, method: &str, params: Json) -> Result<Json> {
		if self.finished || self.questions >= 4 {
			return Err(invalid());
		}
		self.questions += 1;
		self.call(method, params)
	}

	fn call(&mut self, method: &str, params: Json) -> Result<Json> {
		self.id += 1;
		let msg = json!({"jsonrpc":"2.0","method":method,"id":self.id,"params":params}).to_string();
		if self.id > 128 || msg.len() >= 4096 {
			return Err(invalid());
		}
		let start = Instant::now();
		let mut reply = (self.exchange)(&msg)?;
		*self.wait.borrow_mut() += start.elapsed();
		if (matches!(method, "run.form" | "run.view")
			&& reply.as_object().is_none_or(|o| o.len() != 3))
			|| reply["jsonrpc"] != "2.0"
			|| reply["id"] != self.id
			|| reply.get("result").is_none()
		{
			return Err(invalid());
		}
		Ok(reply["result"].take())
	}
}

fn text(v: Value, n: usize) -> Result<String> {
	let Value::String(v) = v else {
		return Err(invalid());
	};
	if v.as_bytes().len() > 4 * n {
		return Err(invalid());
	}
	let s = v.to_str()?;
	if s.trim().is_empty() || s.chars().count() > n || s.chars().any(char::is_control) {
		return Err(invalid());
	}
	Ok(s.to_string())
}

// Read dense arrays without indexing through script metatables. Bound each
// dimension before allocating a host vector. Sparse and mixed keys fail.
fn dense<T>(
	table: mlua::Table,
	lo: usize,
	hi: usize,
	f: impl Fn(Value) -> Result<T>,
) -> Result<Vec<T>> {
	let n = table.raw_len();
	if !(lo..=hi).contains(&n) || table.pairs::<Value, Value>().take(n + 1).count() != n {
		return Err(invalid());
	}
	(1..=n).map(|i| f(table.raw_get(i)?)).collect()
}

fn array(
	table: mlua::Table,
	lo: usize,
	hi: usize,
	f: impl Fn(Value) -> Result<Json>,
) -> Result<Json> {
	dense(table, lo, hi, f).map(Json::Array)
}

#[derive(Serialize)]
struct Field {
	id:      String,
	label:   String,
	choices: Vec<String>,
	value:   String,
}

// Reject metatables even when their hooks would not be consulted. Only
// raw, bounded reads of the declared field keys enter the private RPC.
fn plain_table(v: Value) -> Result<mlua::Table> {
	match v {
		Value::Table(t) if t.metatable().is_none() => Ok(t),
		_ => Err(invalid()),
	}
}

fn label(v: Value) -> Result<String> {
	let s = text(v, 16)?;
	if s.trim() != s || !s.chars().any(char::is_alphanumeric) {
		return Err(invalid());
	}
	Ok(s)
}

fn identifier(v: Value) -> Result<String> {
	let id = text(v, 24)?;
	if !id.starts_with(|c: char| c.is_ascii_lowercase())
		|| !id
			.bytes()
			.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
	{
		return Err(invalid());
	}
	Ok(id)
}

fn field(v: Value) -> Result<Field> {
	let t = plain_table(v)?;
	if t.pairs::<Value, Value>().take(5).count() != 4 {
		return Err(invalid());
	}
	let id = identifier(t.raw_get("id")?)?;
	let name = label(t.raw_get("label")?)?;
	let choices = dense(plain_table(t.raw_get("choices")?)?, 2, 4, label)?;
	let value = label(t.raw_get("value")?)?;
	// The host also rejects Unicode-equivalent labels after normalization.
	if !choices.contains(&value)
		|| choices
			.iter()
			.enumerate()
			.any(|(i, s)| choices[..i].contains(s))
	{
		return Err(invalid());
	}
	Ok(Field { id, label: name, choices, value })
}

fn form(lua: &Lua, ch: &RefCell<Channel>, mut args: mlua::MultiValue) -> Result<mlua::Table> {
	if args.len() != 2 {
		return Err(invalid());
	}
	let title = text(args.pop_front().ok_or_else(invalid)?, 80)?;
	let fields = dense(plain_table(args.pop_front().ok_or_else(invalid)?)?, 1, 3, field)?;
	if fields
		.iter()
		.enumerate()
		.any(|(i, f)| fields[..i].iter().any(|prior| prior.id == f.id))
	{
		return Err(invalid());
	}
	let response = ch
		.borrow_mut()
		.question("run.form", json!({"title":title, "fields":fields}))?;
	let answer = response.as_object().ok_or_else(invalid)?;
	let event = lua.create_table()?;
	match (response["event"].as_str(), answer.len()) {
		(Some("finish"), 1) => {
			ch.borrow_mut().finished = true;
			event.raw_set("event", "finish")?;
		},
		(Some("apply"), 2) => {
			let values = response["values"]
				.as_object()
				.filter(|v| v.len() == fields.len())
				.ok_or_else(invalid)?;
			let selected = lua.create_table()?;
			for f in fields {
				let value = values
					.get(&f.id)
					.and_then(Json::as_str)
					.ok_or_else(invalid)?;
				if !f.choices.iter().any(|v| v == value) {
					return Err(invalid());
				}
				selected.raw_set(f.id, value)?;
			}
			event.raw_set("event", "apply")?;
			event.raw_set("values", selected)?;
		},
		_ => return Err(invalid()),
	}
	Ok(event)
}

// Only one row level is legal. No generic Lua-to-JSON conversion, style
// or handler properties cross the boundary, even on a cyclic input.
fn view_node(value: Value, top: bool) -> Result<Json> {
	let node = plain_table(value)?;
	if node.pairs::<Value, Value>().take(4).count() != 3 {
		return Err(invalid());
	}
	let key = identifier(node.raw_get("key")?)?;
	let kind = text(node.raw_get("kind")?, 6)?;
	if top && kind == "row" {
		let children =
			array(plain_table(node.raw_get("children")?)?, 1, 3, |child| view_node(child, false))?;
		return Ok(json!({"kind":kind,"key":key,"children":children}));
	}
	let caption = match kind.as_str() {
		"text" => text(node.raw_get("text")?, 96)?,
		"button" => label(node.raw_get("text")?)?,
		_ => return Err(invalid()),
	};
	Ok(json!({"kind":kind,"key":key,"text":caption}))
}

fn view(lua: &Lua, ch: &RefCell<Channel>, mut args: mlua::MultiValue) -> Result<mlua::Table> {
	if args.len() != 1 {
		return Err(invalid());
	}
	let nodes =
		dense(plain_table(args.pop_front().ok_or_else(invalid)?)?, 1, 8, |n| view_node(n, true))?;
	let mut keys = Vec::new();
	let mut buttons = Vec::new();
	for row in &nodes {
		for node in std::iter::once(row).chain(row["children"].as_array().into_iter().flatten()) {
			let key = node["key"].as_str().ok_or_else(invalid)?;
			if keys.len() == 20 || keys.contains(&key) {
				return Err(invalid());
			}
			keys.push(key);
			if node["kind"] == "button" {
				buttons.push(key);
			}
		}
	}
	if buttons.len() > 6 {
		return Err(invalid());
	}
	let reply = ch
		.borrow_mut()
		.question("run.view", json!({"nodes":nodes}))?;
	let answer = reply.as_object().ok_or_else(invalid)?;
	let event = lua.create_table()?;
	match (reply["event"].as_str(), answer.len()) {
		(Some("finish"), 1) => {
			ch.borrow_mut().finished = true;
			event.raw_set("event", "finish")?;
		},
		(Some("click"), 2) => {
			let key = reply["key"]
				.as_str()
				.filter(|key| buttons.contains(key))
				.ok_or_else(invalid)?;
			event.raw_set("event", "click")?;
			event.raw_set("key", key)?;
		},
		_ => return Err(invalid()),
	}
	Ok(event)
}

fn displays(lua: &Lua, api: &mlua::Table, ch: &Rc<RefCell<Channel>>) -> Result<()> {
	let send = || {
		let ch = ch.clone();
		move |data| {
			if ch.borrow_mut().call("run.display", data)? == true {
				Ok(())
			} else {
				Err(invalid())
			}
		}
	};
	let log = send();
	api.set(
		"log",
		lua.create_function(move |_, line: Value| log(json!({"line":text(line,160)?})))?,
	)?;
	let trend = send();
	api.set(
		"trend",
		lua.create_function(move |_, (label, points): (Value, mlua::Table)| {
			let points = array(points, 2, 64, |v| {
				let n = match v {
					Value::Integer(i) => i as f64,
					Value::Number(n) => n,
					_ => return Err(invalid()),
				};
				if !n.is_finite() || n.abs() > 1e12 {
					return Err(invalid());
				}
				Ok(json!(n))
			})?;
			trend(json!({"label":text(label,40)?,"points":points}))
		})?,
	)?;
	let table = send();
	api.set(
		"table",
		lua.create_function(move |_, (columns, rows): (mlua::Table, mlua::Table)| {
			let n = columns.raw_len();
			let columns = array(columns, 1, 4, |v| text(v, 24).map(Json::String))?;
			let rows = array(rows, 1, 10, |v| {
				let Value::Table(row) = v else {
					return Err(invalid());
				};
				array(row, n, n, |s| text(s, 64).map(Json::String))
			})?;
			table(json!({"columns":columns,"rows":rows}))
		})?,
	)?;
	Ok(())
}

fn invoke(source: &str, args: &[Json], ch: Rc<RefCell<Channel>>) -> Result<String> {
	if source.len() > MAX_SCRIPT as usize || args.len() > 32 {
		return Err(invalid());
	}
	let lua = sandbox(ch.borrow().wait.clone())?;
	let api = lua.create_table()?;
	let data = lua.create_table()?;
	for (i, value) in args.iter().enumerate() {
		let s = value
			.as_str()
			.filter(|s| s.len() <= 1024)
			.ok_or_else(invalid)?;
		data.set(i + 1, s)?;
	}
	data.set_readonly(true);
	api.set("args", data)?;
	if ch.borrow().display {
		displays(&lua, &api, &ch)?;
	}
	api.set("propose", lua.create_function(propose)?)?;
	if ch.borrow().view {
		let views = ch.clone();
		api.set("view", lua.create_function(move |lua, args| view(lua, &views, args))?)?;
	}
	if ch.borrow().form {
		let forms = ch.clone();
		api.set("form", lua.create_function(move |lua, args| form(lua, &forms, args))?)?;
	}
	if ch.borrow().choose {
		let choices = ch.clone();
		api.set(
			"choose",
			lua.create_function(move |_, (question, labels): (Value, mlua::Table)| {
				let question = text(question, 160)?;
				let labels = array(labels, 2, 6, |v| text(v, 16).map(Json::String))?;
				let answer = choices
					.borrow_mut()
					.question("run.choose", json!({"question": question, "labels": labels}))?;
				if !labels
					.as_array()
					.is_some_and(|items| items.contains(&answer))
				{
					return Err(invalid());
				}
				answer.as_str().map(str::to_owned).ok_or_else(invalid)
			})?,
		)?;
	}
	let progress = ch.clone();
	api.set(
		"progress",
		lua.create_function(move |_, v: Value| {
			let Value::Integer(n @ 0..=100) = v else {
				return Err(invalid());
			};
			if progress
				.borrow_mut()
				.call("run.progress", json!({"percent":n}))?
				!= true
			{
				return Err(invalid());
			}
			Ok(())
		})?,
	)?;
	api.set(
		"ask",
		lua.create_function(move |_, v: Value| {
			let question = text(v, 160)?;
			ch.borrow_mut()
				.question("run.ask", json!({"question":question}))?
				.as_bool()
				.ok_or_else(invalid)
		})?,
	)?;
	api.set_readonly(true);
	lua.globals().set("mint", api)?;
	lua.sandbox(true)?;
	text(
		lua.load(source)
			.set_name("tool")
			.set_mode(ChunkMode::Text)
			.eval()?,
		512,
	)
}

pub(super) fn run() -> Result<()> {
	let input = read(512 * 1024)?;
	let source = input["source"].as_str().ok_or_else(invalid)?;
	let args = input["args"].as_array().ok_or_else(invalid)?;
	let methods = json!(["run.progress", "run.ask", "run.result"]);
	let ch = Rc::new(RefCell::new(Channel::default()));
	let grant = ch
		.borrow_mut()
		.call("run.hello", json!({"version":1,"capabilities":methods}))?;
	if grant["version"] != 1
		|| grant["capabilities"] != methods
		|| grant["sha256"] != input["sha256"]
		|| !grant["sha256"].is_string()
	{
		return Err(invalid());
	}
	ch.borrow_mut().grant(&grant);
	let result = invoke(source, args, ch.clone())?;
	if ch.borrow_mut().call("run.result", json!({"text":result}))? != true {
		return Err(invalid());
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	fn views(exchange: impl FnMut(&str) -> Result<Json> + 'static) -> Rc<RefCell<Channel>> {
		let mut ch = Channel { exchange: Box::new(exchange), ..Channel::default() };
		ch.grant(&json!({"view_version":1}));
		Rc::new(RefCell::new(ch))
	}

	#[test]
	fn view_example_expands_filters_and_finishes_without_an_extra_click() {
		let ch = views(|msg| {
			let req: Json = serde_json::from_str(msg).unwrap();
			assert_eq!(req["method"], "run.view");
			let id = req["id"].as_u64().unwrap();
			let nodes = &req["params"]["nodes"];
			let result = match id {
				1 => {
					assert_eq!(nodes[2]["children"][1]["key"], "toggle02");
					json!({"event":"click", "key":"toggle02"})
				},
				2 => {
					assert_eq!(nodes[3]["key"], "slots02");
					json!({"event":"click", "key":"filter"})
				},
				3 => {
					assert_eq!(nodes[2]["key"], "slots02");
					assert_eq!(nodes[1]["key"], "board02");
					json!({"event":"click", "key":"toggle03"})
				},
				4 => {
					assert_eq!(nodes[3]["key"], "slots03");
					assert_eq!(nodes[0]["children"].as_array().unwrap().len(), 1);
					json!({"event":"finish"})
				},
				_ => panic!("extra question"),
			};
			Ok(json!({"jsonrpc":"2.0","id":id,"result":result}))
		});
		assert_eq!(
			invoke(include_str!("../../blocks/detail.luau"), &[], ch).unwrap(),
			"Check slots: 02 B, 03 A"
		);
	}

	#[test]
	fn view_needs_a_grant_and_rejects_untrusted_table_shapes_locally() {
		for version in [Json::Null, json!(true), json!(1.0), json!(2)] {
			let mut ch = Channel::default();
			ch.grant(&json!({"view_version":version}));
			assert_eq!(
				invoke("return type(mint.view)", &[], Rc::new(RefCell::new(ch))).unwrap(),
				"nil"
			);
		}
		for args in [
			"{}",
			"{b}, 1",
			"{b,b}",
			"{[2]=b}",
			"{b,more=b}",
			"setmetatable({b},{})",
			"{setmetatable(b,{})}",
			"{r,r}",
			"{cycle}",
			"{bad}",
			"{{kind='button',key='wrong.key',text='Run'}}",
			"{{kind='button',key='btn',text='Run',role='mint.run'}}",
			"{{kind='row',key='wrap',children={r}}}",
		] {
			let source = format!(
				r#"
                local b = {{kind="button", key="open", text="Details"}}
                local r = {{kind="row", key="row", children={{b}}}}
                local cycle = {{kind="row", key="loop"}}
                cycle.children = {{cycle}}
                local bad = {{kind="row", key="bad", children=setmetatable({{b}}, {{}})}}
                mint.view({args})
                return "unexpected"
            "#
			);
			assert!(invoke(&source, &[], views(|_| panic!("invalid view sent"))).is_err(), "{args}");
		}
	}

	#[test]
	fn view_reply_only_selects_current_buttons_and_finish_closes_questions() {
		let source = r#"
			local v = {{kind="button",key="go",text="Open"},{kind="text",key="note",text="Data"}}
			local answer = mint.view(v)
			return answer.event
		"#;
		for result in [
			json!({"event":"click","key":"note"}),
			json!({"event":"click","key":"other"}),
			json!({"event":"click","key":"go","extra":false}),
			json!({"event":"finish","key":"go"}),
			json!({"event":"apply"}),
		] {
			let ch = views(move |_| Ok(json!({"jsonrpc":"2.0","id":1,"result":result})));
			assert!(invoke(source, &[], ch).is_err());
		}
		let ch = views(|_| Ok(json!({"jsonrpc":"2.0","id":1,"result":{"event":"finish"}})));
		assert_eq!(invoke(source, &[], ch.clone()).unwrap(), "finish");
		assert!(ch.borrow_mut().question("run.ask", json!({})).is_err());
	}

	const FORM: &str = r#"
		local f = {id="window", label="窗口", choices={"Last 4","All"}, value="All"}
		local g = {id="threshold", label="Threshold", choices={"10","20","30"}, value="20"}
		local function show() return mint.form("Sample filter", {f,g}) end
	"#;

	fn forms(exchange: impl FnMut(&str) -> Result<Json> + 'static) -> Rc<RefCell<Channel>> {
		let mut ch = Channel { exchange: Box::new(exchange), ..Channel::default() };
		ch.grant(&json!({"form_version":1, "choose_version":1, "display_version":1}));
		Rc::new(RefCell::new(ch))
	}

	#[test]
	fn form_example_uses_only_applied_values() {
		let sample = include_str!("../README.md")
			.split_once("~~~lua")
			.unwrap()
			.1
			.split_once("~~~")
			.unwrap()
			.0;
		let ch = forms(|msg| {
			let request: Json = serde_json::from_str(msg).unwrap();
			let id = request["id"].as_u64().unwrap();
			let result = match id {
				1 | 3 => {
					let row = if id == 1 {
						["All", "20", "2"]
					} else {
						["Last 4", "10", "3"]
					};
					assert_eq!(request["params"]["rows"], json!([row]));
					json!(true)
				},
				2 => json!({"event":"apply","values":{"window":"Last 4","threshold":"10"}}),
				4 => json!({"event":"finish"}),
				_ => panic!(),
			};
			Ok(json!({"jsonrpc":"2.0","id":id,"result":result}))
		});
		assert_eq!(invoke(sample, &[], ch.clone()).unwrap(), "Last 4 above 10");
		assert_eq!(ch.borrow().id, 4);
	}

	#[test]
	fn form_needs_its_own_capability() {
		for grant in [
			json!({}),
			json!({"choose_version":1}),
			json!({"form_version":true}),
			json!({"form_version":2}),
			json!({"form_version":"1"}),
			json!({"form_version":1.0}),
		] {
			let mut ch = Channel::default();
			ch.grant(&grant);
			assert_eq!(
				invoke("return type(mint.form)", &[], Rc::new(RefCell::new(ch))).unwrap(),
				"nil"
			);
		}
	}

	#[test]
	fn form_apply_refresh_and_finish_with_no_draft_and_no_more_questions() {
		fn exchange(msg: &str) -> Result<Json> {
			let call: Json = serde_json::from_str(msg).unwrap();
			let id = call["id"].as_u64().unwrap();
			let result = match id {
				1 | 3 => {
					assert_eq!(call["method"], "run.form");
					let fields = &call["params"]["fields"];
					assert_eq!(fields[0]["label"], "窗口");
					assert_eq!(fields[0]["value"], if id == 1 { "All" } else { "Last 4" });
					assert_eq!(fields[1]["choices"], json!(["10", "20", "30"]));
					if id == 1 {
						json!({"event":"apply","values":{"window":"Last 4","threshold":"10"}})
					} else {
						json!({"event":"finish"})
					}
				},
				2 => {
					assert_eq!(call["method"], "run.display");
					assert_eq!(call["params"]["rows"], json!([["Last 4", "10"]]));
					json!(true)
				},
				_ => panic!("no further questions after finish"),
			};
			Ok(json!({"jsonrpc":"2.0", "id":id, "result":result}))
		}
		let script = FORM.to_owned()
			+ r#"
			local applied = show()
			assert(applied.event == "apply")
			f.value, g.value = applied.values.window, applied.values.threshold
			mint.table({"Window","Threshold"}, {{f.value,g.value}})
			local done = show()
			assert(done.event == "finish" and done.values == nil)
		"#;
		assert_eq!(
			invoke(&(script.clone() + "return f.value"), &[], forms(exchange)).unwrap(),
			"Last 4"
		);
		for again in ["show()", "mint.ask('More?')", "mint.choose('Q', {'A','B'})"] {
			assert!(invoke(&format!("{script}{again}; return 'bad'"), &[], forms(exchange)).is_err());
		}
	}

	#[test]
	fn form_rejects_bad_fields_before_rpc_and_never_invokes_metamethods() {
		for bad in [
			"mint.form('Q',{})",
			"mint.form('Q',{f,f})",
			"mint.form('Q',{f,g,[4]=f})",
			"mint.form('Q',{f,extra=1})",
			"mint.form('Q',{f},'extra')",
			"mint.form(1,{f})",
			"mint.form(string.rep('a',81),{f})",
			"mint.form('Q',{1})",
			"f.id='Bad'; show()",
			"f.id='1st'; show()",
			"f.id=string.rep('a',25); show()",
			"f.id='a.b'; show()",
			"f.value='unknown'; show()",
			"f.value=nil; show()",
			"f.label=' x'; show()",
			"f.label='...'; show()",
			"f.command='extra'; show()",
			"f.choices={'All'}; show()",
			"f.choices={'All','All'}; show()",
			"f.choices={'All',true}; show()",
			"f.choices={'All','X','Y','Z','W'}; show()",
			"f.choices={'All', [3]='B'}; show()",
			"f.choices={'All',action='B'}; show()",
			"f.choices={'All','B '}; show()",
			"f.choices={'All',string.rep('b',17)}; show()",
			"mint.form('Q',setmetatable({f}, mt))",
			"setmetatable(f, mt); show()",
			"setmetatable(g.choices, mt); show()",
		] {
			let prefix = "local function trap() mint.progress(1) end; local \
			              mt={__index=trap,__len=trap,__iter=trap}; ";
			let ch = forms(|_| panic!("invalid field or metamethod reached RPC"));
			assert!(invoke(&format!("{FORM}{prefix}{bad}; return 'bad'"), &[], ch).is_err(), "{bad}");
		}
	}

	#[test]
	fn form_rejects_invalid_events_or_disconnection() {
		let script = FORM.to_owned() + "show(); return 'bad'";
		for result in [
			json!(true),
			json!({}),
			json!({"event":"cancel"}),
			json!({"event":"finish","values":{}}),
			json!({"event":"apply"}),
			json!({"event":"apply","values":{"window":"All"}}),
			json!({"event":"apply","values":{"window":"All","threshold":10}}),
			json!({"event":"apply","values":{"window":"All","threshold":"40"}}),
			json!({"event":"apply","values":{"window":"All","threshold":"20","extra":"X"}}),
			json!({"event":"apply","values":{"window":"All","threshold":"20"},"action":"X"}),
		] {
			let ch = forms(move |_| Ok(json!({"jsonrpc":"2.0","id":1,"result":result})));
			assert!(invoke(&script, &[], ch).is_err());
		}
		for reply in [
			json!({"jsonrpc":"2.0","id":2,"result":{"event":"finish"}}),
			json!({"jsonrpc":"2.0","id":1,"result":{"event":"finish"},"error":"closed"}),
		] {
			assert!(invoke(&script, &[], forms(move |_| Ok(reply.clone()))).is_err());
		}
		let closed = forms(|_| Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into()));
		assert!(invoke(&script, &[], closed.clone()).is_err());
		assert_eq!(closed.borrow().id, 1);
	}

	#[test]
	fn form_shares_question_budget_and_excludes_operator_wait_from_vm_time() {
		let ch = forms(|msg| {
			let call: Json = serde_json::from_str(msg).unwrap();
			let id = call["id"].as_u64().unwrap();
			let result = match call["method"].as_str().unwrap() {
				"run.ask" => json!(true),
				"run.choose" => json!("A"),
				"run.form" => {
					if id == 3 {
						std::thread::sleep(Duration::from_millis(550));
					}
					json!({"event":"apply","values":{"window":"All","threshold":"10"}})
				},
				_ => panic!(),
			};
			Ok(json!({"jsonrpc":"2.0","id":id,"result":result}))
		});
		let script =
			FORM.to_owned() + "mint.ask('Q'); mint.choose('Q',{'A','B'}); show(); return show().event";
		assert_eq!(invoke(&script, &[], ch.clone()).unwrap(), "apply");
		assert!(ch.borrow_mut().question("run.form", json!({})).is_err());
		assert_eq!(ch.borrow().id, 4);
	}
	#[test]
	fn propose_is_a_bounded_result_without_side_effects() {
		let reference = json!({"action":"a".repeat(64),"args":[["x",""],["y",""]],"v":1});
		let call = |s| invoke(s, &[json!(reference.to_string())], Rc::default());
		let valid = call("return mint.propose(mint.args[1], {y='A',x='COM7'})").unwrap();
		let value: Json = serde_json::from_str(valid.strip_prefix("mint-action:").unwrap()).unwrap();
		assert_eq!(value["args"], json!([["x", "COM7"], ["y", "A"]]));
		for s in [
			"return mint.propose(mint.args[1], {z='A',x='COM7'})",
			"return mint.propose(mint.args[1], {x='COM7'})",
			"return mint.propose(mint.args[1], {x=42,y='ok'})",
			"return mint.propose(mint.args[1], {x='test\\nok',y='ok'})",
			"return mint.propose(mint.args[1], {x=string.rep('x',500),y='ok'})",
			"return mint.propose(mint.args[1], {x='COM7',y='ok',send='yes'})",
			"return mint.propose('{}', {})",
		] {
			assert!(call(s).is_err(), "{s}");
		}
	}

	#[test]
	fn choose_needs_grant_and_dense_bounded_labels() {
		assert_eq!(invoke("return type(mint.choose)", &[], Rc::default()).unwrap(), "nil");
		for s in [
			"return mint.choose('q', {'A'})",
			"return mint.choose('q', {'A','B','C','D','E','F','G'})",
			"return mint.choose('q', {'A',label='B'})",
			"return mint.choose('q', {'A',false})",
			"return mint.choose('q', {'A',string.rep('b',17)})",
			"return mint.choose('', {'A','B'})",
		] {
			let channel = Rc::new(RefCell::new(Channel { choose: true, ..Channel::default() }));
			assert!(invoke(s, &[], channel.clone()).is_err(), "{s}");
			assert_eq!(channel.borrow().id, 0);
		}
	}

	#[test]
	fn tool_boundary() {
		let call = |s| invoke(s, &[json!("blue")], Rc::default());
		assert_eq!(
			call(
				"assert(not os and not io and not debug and not print and not require and not \
				 loadstring and not mint.send and not mint.capture); return mint.args[1]"
			)
			.unwrap(),
			"blue"
		);
		for s in [
			"mint.args[1]='red';return 'red'",
			"return 1",
			"return 'a\\nb'",
			"return string.rep('a',513)",
			"return string.rep('a',16000000)",
			"while true do end",
		] {
			assert!(call(s).is_err());
		}
	}
}
