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

#[derive(Default)]
struct Channel {
	display:   bool,
	choose:    bool,
	id:        u32,
	questions: u8,
	wait:      Rc<RefCell<Duration>>,
}

impl Channel {
	fn question(&mut self, method: &str, params: Json) -> Result<Json> {
		if self.questions >= 4 {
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
		let mut out = std::io::stdout().lock();
		writeln!(out, "{msg}")?;
		out.flush()?;
		let mut reply = read(4096)?;
		*self.wait.borrow_mut() += start.elapsed();
		if reply["jsonrpc"] != "2.0" || reply["id"] != self.id || reply.get("result").is_none() {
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
fn array(
	table: mlua::Table,
	lo: usize,
	hi: usize,
	f: impl Fn(Value) -> Result<Json>,
) -> Result<Json> {
	let n = table.raw_len();
	if !(lo..=hi).contains(&n) || table.pairs::<Value, Value>().take(n + 1).count() != n {
		return Err(invalid());
	}
	(1..=n)
		.map(|i| f(table.raw_get(i)?))
		.collect::<Result<Vec<_>>>()
		.map(Json::Array)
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
	ch.borrow_mut().display = grant["display_version"] == 1;
	ch.borrow_mut().choose = grant["choose_version"] == 1;
	let result = invoke(source, args, ch.clone())?;
	if ch.borrow_mut().call("run.result", json!({"text":result}))? != true {
		return Err(invalid());
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;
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
