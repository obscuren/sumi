//! Prints the rules and all tools as a model gets them, as one JSON object. The trial with a real model
//! reads this, so that it asks with the very same bytes.
//!
//! ```sh
//! cargo run -q --manifest-path frameworks/Cargo.toml -p sumi-ai --example tools
//! ```

use serde_json::{Value, json};
use sumi_ai::{About, Code, Tools};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let tools = Tools::WINDOWS | Tools::LOOK | Tools::FIND | Tools::SAVE;
    let about = About {
        place: "another computer (My Mac)",
        called: Some("Qwen3.8 27B"),
    };
    let code = Code::kept("K7QD").ok_or("this is no code")?;
    let list = tools.list().into_iter().map(|tool| {
        let schema: Value = serde_json::from_str(&tool.schema)?;
        let function = json!({"name": tool.name, "description": tool.text, "parameters": schema});
        Ok(json!({"type": "function", "function": function}))
    });
    let list = list.collect::<serde_json::Result<Vec<_>>>()?;
    let all = json!({"code": code.secret(), "rules": tools.rules(&about, &code), "tools": list});
    println!("{}", serde_json::to_string_pretty(&all)?);
    Ok(())
}
