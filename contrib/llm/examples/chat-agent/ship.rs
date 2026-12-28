//! Two tiny MCP servers, `ship` and `galley`, that share one small world.
//! In a real host these are `McpServer::http(name, url)` or an SDK session.

use std::sync::{Arc, Mutex};

use bashkit::{McpClient, McpError, McpMount, McpServer, async_trait};
use serde_json::{Value, json};

const DECKS: [&str; 3] = ["bridge", "galley", "cargo"];
const LOG: &str = "\
03:10 Knocking in the cargo deck. Nobody is supposed to be there.
03:12 Knocking stops. Purring starts.
03:15 A bag of coffee beans was delivered to the cargo deck by mistake.
03:20 The captain's last words before bed: 'No coffee, no flying.'
";

struct World {
    /// Deck of each item, in the order of `ITEMS`.
    items: Vec<(&'static str, String)>,
    /// Light mode of each of `DECKS`.
    lights: [String; 3],
}

struct Server {
    name: &'static str,
    world: Arc<Mutex<World>>,
}

/// The mount for `/mcp`.
pub fn mount() -> McpMount {
    let world = Arc::new(Mutex::new(World {
        items: vec![
            ("coffee beans", "cargo".into()),
            ("cat", "cargo".into()),
            ("captain", "bridge".into()),
        ],
        lights: ["white", "white", "off"].map(Into::into),
    }));
    let server = |name| {
        let world = Arc::clone(&world);
        McpServer::client(name, Arc::new(Server { name, world }))
    };
    McpMount::new()
        .server(server("ship"))
        .server(server("galley"))
}

fn tool(name: &str, description: &str, fields: Value) -> Value {
    let required: Vec<_> = fields
        .as_object()
        .into_iter()
        .flat_map(|f| f.keys())
        .collect();
    json!({
        "name": name, "description": description,
        "inputSchema": {"type": "object", "properties": fields, "required": required},
    })
}

fn tools(server: &str) -> Value {
    let deck = json!({"type": "string", "enum": DECKS});
    match server {
        "ship" => json!([
            tool(
                "scan_deck",
                "See who and what is on a deck, and its lights",
                json!({"deck": deck})
            ),
            tool(
                "carry",
                "The robot arm carries an item to a deck",
                json!({
                    "item": {"type": "string"}, "to": deck,
                })
            ),
            tool(
                "set_lights",
                "Change the lights of a deck",
                json!({
                    "deck": deck, "mode": {"type": "string", "enum": ["off", "white", "disco"]},
                })
            ),
        ]),
        _ => json!([tool(
            "brew",
            "Brew a drink. Coffee needs coffee beans on the galley deck",
            json!({"drink": {"type": "string", "enum": ["coffee", "tea"]}})
        )]),
    }
}

impl World {
    fn call(&mut self, tool: &str, args: &Value) -> Result<Value, String> {
        let arg = |name: &str| args[name].as_str().unwrap_or_default();
        let deck = |name: &str| {
            let found = DECKS.iter().position(|deck| *deck == arg(name));
            found.ok_or_else(|| format!("no such deck: '{}'", arg(name)))
        };
        match tool {
            "scan_deck" => {
                let index = deck("deck")?;
                let here = |(_, at): &&(&str, String)| at == DECKS[index];
                let found: Vec<_> = self.items.iter().filter(here).map(|i| i.0).collect();
                Ok(json!({"deck": DECKS[index], "lights": self.lights[index], "found": found}))
            }
            "carry" => {
                let to = DECKS[deck("to")?];
                match arg("item") {
                    "cat" => return Err("the cat declines to be carried".into()),
                    "captain" => return Err("the captain can walk".into()),
                    _ => {}
                }
                let item = self.items.iter_mut().find(|(name, _)| *name == arg("item"));
                let item = item.ok_or_else(|| format!("no such item: '{}'", arg("item")))?;
                item.1 = to.into();
                Ok(json!({"carried": item.0, "to": to}))
            }
            "set_lights" => {
                let index = deck("deck")?;
                self.lights[index] = arg("mode").into();
                let party = arg("mode") == "disco" && DECKS[index] == "cargo";
                let note = if party { "the cat is dancing" } else { "done" };
                Ok(json!({"deck": DECKS[index], "lights": arg("mode"), "note": note}))
            }
            "brew" => {
                let beans = self
                    .items
                    .iter()
                    .any(|i| *i == ("coffee beans", "galley".into()));
                if arg("drink") == "coffee" && !beans {
                    return Err("no coffee beans on the galley deck".into());
                }
                Ok(json!({"ready": arg("drink"), "temperature": "lava"}))
            }
            _ => Err(format!("no such tool: {tool}")),
        }
    }
}

#[async_trait]
impl McpClient for Server {
    async fn request(&self, method: &str, params: Value) -> Result<Value, McpError> {
        let log = json!({"uri": "ship://log", "name": "Ship's log of last night"});
        Ok(match method {
            "initialize" => json!({
                "protocolVersion": params["protocolVersion"],
                "capabilities": {"tools": {}, "resources": {}},
                "serverInfo": {"name": self.name, "version": "1.0.0"},
            }),
            "tools/list" => json!({"tools": tools(self.name)}),
            "resources/list" if self.name == "ship" => json!({"resources": [log]}),
            "resources/list" => json!({"resources": []}),
            "resources/templates/list" => json!({"resourceTemplates": []}),
            "resources/read" => json!({"contents": [{"uri": params["uri"], "text": LOG}]}),
            "tools/call" => {
                let tool = params["name"].as_str().unwrap_or_default();
                let mut world = self.world.lock().unwrap();
                match world.call(tool, &params["arguments"]) {
                    Ok(value) => json!({"structuredContent": value, "content": []}),
                    Err(text) => {
                        json!({"isError": true, "content": [{"type": "text", "text": text}]})
                    }
                }
            }
            _ => {
                return Err(McpError::Rpc {
                    code: McpError::METHOD_NOT_FOUND,
                    message: "Method not found".into(),
                    data: None,
                });
            }
        })
    }
}
