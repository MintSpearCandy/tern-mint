//! Build an action list. No transport handles or execution authority enter
//! Luau.
use std::{
	cell::RefCell,
	io::Read,
	process::ExitCode,
	rc::Rc,
	time::{Duration, Instant},
};

use mlua::{ChunkMode, Error, Lua, LuaOptions, Result, StdLib, Value, VmState};
use serde_json::{Value as Json, json};

mod tool;

const MAX_SCRIPT: u64 = 65536;
const MAX_STEPS: usize = 32;

fn sandbox(elapsed: Rc<RefCell<Duration>>) -> Result<Lua> {
	let lua = Lua::new_with(
		StdLib::STRING | StdLib::MATH | StdLib::TABLE | StdLib::UTF8,
		LuaOptions::default(),
	)?;
	lua.set_memory_limit(8 * 1024 * 1024)?;
	let deadline = Instant::now() + Duration::from_millis(500);
	lua.set_interrupt(move |_| {
		if Instant::now() >= deadline + *elapsed.borrow() {
			return Err(Error::runtime("Script time limit reached"));
		}
		Ok(VmState::Continue)
	});
	let globals = lua.globals();
	for key in [
		"os",
		"io",
		"debug",
		"print",
		"require",
		"load",
		"loadstring",
		"getfenv",
		"setfenv",
		"pcall",
		"xpcall",
		"collectgarbage",
	] {
		globals.set(key, Value::Nil)?;
	}
	Ok(lua)
}

fn compile(source: &str) -> Result<Vec<Json>> {
	if source.len() > MAX_SCRIPT as usize {
		return Err(Error::runtime("Script exceeds 64 KiB"));
	}
	let lua = sandbox(Rc::default())?;
	let steps = Rc::new(RefCell::new(Vec::new()));
	let api = lua.create_table()?;
	for op in ["send", "snippet", "capture"] {
		let sink = Rc::clone(&steps);
		api.set(
			op,
			lua.create_function(move |_, args: mlua::MultiValue| {
				let mut result = sink.borrow_mut();
				if result.len() >= MAX_STEPS {
					return Err(Error::runtime("Too many steps"));
				}
				let step = if op == "capture" {
					if !args.is_empty() {
						return Err(Error::runtime("capture takes no arguments"));
					}
					json!({"op":op})
				} else {
					let Some(Value::String(raw)) = args.front() else {
						return Err(Error::runtime("Expected text"));
					};
					let text = raw.to_str()?;
					if text.is_empty() || text.len() > 1024 || text.chars().any(char::is_control) {
						return Err(Error::runtime("Expected 1 to 1024 bytes without controls"));
					}
					let enter = match (args.get(1), args.len()) {
						(None, 1) => false,
						(Some(Value::Boolean(v)), 2) => *v,
						_ => return Err(Error::runtime("Expected optional enter boolean")),
					};
					if op == "send" {
						json!({"op":op,"text":text.as_ref(),"enter":enter})
					} else {
						json!({"op":op,"name":text.as_ref(),"enter":enter})
					}
				};
				result.push(step);
				Ok(())
			})?,
		)?;
	}
	api.set_readonly(true);
	lua.globals().set("mint", api)?;
	lua.sandbox(true)?;
	lua.load(source)
		.set_name("steps")
		.set_mode(ChunkMode::Text)
		.exec()?;
	let result = steps.take();
	if result.is_empty() {
		return Err(Error::runtime("Script produced no steps"));
	}
	Ok(result)
}

fn run() -> Result<()> {
	let args: Vec<_> = std::env::args_os().skip(1).collect();
	let [path] = &args[..] else {
		return Err(Error::runtime("Usage: mint-luau FILE.luau"));
	};
	let mut s = String::new();
	std::fs::File::open(path)?
		.take(MAX_SCRIPT + 1)
		.read_to_string(&mut s)?;
	let actions = compile(s.trim_start_matches('\u{feff}'))?;
	println!("{}", Json::Array(actions));
	Ok(())
}

// The UI needs an offset, never the failed source, the path, or a script's
// own error payload. Leave the original CLI diagnostics alone.
fn source_line(error: &Error) -> Option<u32> {
	let diagnostic = match error {
		Error::SyntaxError { message, .. } | Error::RuntimeError(message) => {
			message.lines().next()?
		},
		Error::CallbackError { traceback, .. } => traceback,
		_ => return None,
	};
	diagnostic.lines().find_map(|line| {
		let line = line.trim_start();
		let suffix = line
			.strip_prefix("[string \"steps\"]:")
			.or_else(|| line.strip_prefix("steps:"))?;
		let line = suffix.split_once(':')?.0.parse::<u32>().ok()?;
		(1..=65537).contains(&line).then_some(line)
	})
}

fn main() -> ExitCode {
	if std::env::args_os()
		.skip(1)
		.eq(["--tool", "rpc-v1"].map(std::ffi::OsString::from))
	{
		return if tool::run().is_ok() {
			ExitCode::SUCCESS
		} else {
			ExitCode::FAILURE
		};
	}
	match run() {
		Ok(()) => ExitCode::SUCCESS,
		Err(e) => {
			if std::env::var_os("TERN_MINT_LUAU_LINE").as_deref() == Some("1".as_ref()) {
				if let Some(line) = source_line(&e) {
					println!("{line}");
				}
			} else {
				eprintln!("{e}");
			}
			ExitCode::FAILURE
		},
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn errors_point_to_a_chunk_line_without_returning_its_contents() {
		for bad in ["local x = )", "mint.capture(1)", "error('private text')"] {
			let error = compile(&format!("mint.capture()\n{bad}")).unwrap_err();
			assert_eq!(source_line(&error), Some(2), "{error}");
		}
		assert_eq!(source_line(&Error::runtime("unknown\nsteps:4: fake")), None);
	}
	#[test]
	fn generate() -> Result<()> {
		let steps = compile(
			r#"for i=1,2 do mint.send("test"..i) end mint.snippet("build",true) mint.capture()"#,
		)?;
		assert_eq!(steps, vec![
			json!({"op":"send","text":"test1","enter":false}),
			json!({"op":"send","text":"test2","enter":false}),
			json!({"op":"snippet","name":"build","enter":true}),
			json!({"op":"capture"})
		]);
		Ok(())
	}
	#[test]
	fn reject_partial_or_invalid_scripts() {
		for bad in [
			"",
			"mint.send('ok') error('stop')",
			"mint.send('run\\n')",
			"mint.capture(1)",
			"mint.send('hi',1)",
			"mint.send('hi',false,true)",
			"for i=1,33 do mint.capture() end",
		] {
			assert!(compile(bad).is_err());
		}
	}
	#[test]
	fn limited_capabilities() {
		for bad in [
			"io.open('file')",
			"os.execute('echo hello')",
			"require('x')",
			"print('x')",
			"mint.send=print",
			"loadstring('')",
		] {
			assert!(compile(&format!("{bad} mint.capture()")).is_err());
		}
	}
	#[test]
	fn limits() {
		assert!(compile("while true do end").is_err());
		assert!(compile("mint.send(string.rep('x',10000000))").is_err());
		assert!(compile(&" ".repeat(65537)).is_err());
	}
}
