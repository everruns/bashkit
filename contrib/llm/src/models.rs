//! From the name after `-m` to a provider and a model id.

use bashkit::CommandContext;
use everruns_contracts::model_profile_data::ServiceKind;
use everruns_contracts::{
    DriverRegistry, ModelProfile, ModelProfileEntry, Provider, get_model_profile,
    profile_entries_for_provider,
};

use crate::Config;
use crate::error::{Result, fail};
use crate::files;

pub(crate) type Aliases = Vec<(String, String)>;

pub(crate) struct Model<'a> {
    pub provider: &'a Provider,
    pub id: String,
}

impl Model<'_> {
    /// `provider/model`, which names exactly this model.
    pub(crate) fn spec(&self) -> String {
        format!("{}/{}", self.provider.id(), self.id)
    }

    pub(crate) fn profile(&self) -> Option<ModelProfile> {
        get_model_profile(&self.provider.driver_id(), &self.id)
    }
}

/// For comparing: `claude-sonnet-4.5` is a common spelling of the id
/// `claude-sonnet-4-5`.
fn loose(name: &str) -> String {
    name.to_ascii_lowercase().replace('.', "-")
}

fn chat_entries(provider: &Provider) -> impl Iterator<Item = ModelProfileEntry> {
    profile_entries_for_provider(&provider.driver_id())
        .into_iter()
        .filter(|entry| entry.service == ServiceKind::Chat)
}

/// Gateways serve models of many vendors as `vendor/model`, and their catalog
/// is larger than the profile table.
fn is_gateway(provider: &Provider) -> bool {
    matches!(
        provider.driver_id().as_str(),
        "openrouter" | "vercel" | "cloudflare"
    )
}

/// Vendor of a model that is newer than the profile table.
fn vendor(name: &str) -> Option<&'static str> {
    let name = name.to_ascii_lowercase();
    [
        ("claude-", "anthropic"),
        ("gpt-", "openai"),
        ("gemini-", "gemini"),
    ]
    .into_iter()
    .find_map(|(prefix, vendor)| name.starts_with(prefix).then_some(vendor))
}

impl Config {
    /// Resolve a model name. `aliases` are the script's own.
    pub(crate) fn resolve(
        &self,
        name: &str,
        aliases: &[(String, String)],
    ) -> std::result::Result<Model<'_>, String> {
        let target = aliases
            .iter()
            .chain(&self.aliases)
            .find(|(alias, _)| alias == name)
            .map_or(name, |(_, model)| model);
        let model = self
            .find(target)
            .ok_or_else(|| format!("Unknown model: {name}, see: llm models"))?;
        match &self.allowed {
            Some(allowed) if !allowed.contains(&model.spec()) => Err(format!(
                "Model {} is not allowed here, see: llm models",
                model.spec()
            )),
            _ => Ok(model),
        }
    }

    fn find(&self, name: &str) -> Option<Model<'_>> {
        if name.is_empty() {
            return None;
        }
        if let Some((id, model)) = name.split_once('/')
            && let Some(provider) = self
                .providers
                .iter()
                .find(|p| p.id().as_str().eq_ignore_ascii_case(id))
            && !model.is_empty()
        {
            return Some(Model {
                provider,
                id: wire_id(provider, model),
            });
        }
        if let Some(model) = self
            .providers
            .iter()
            .find_map(|provider| known_id(provider, name).map(|id| Model { provider, id }))
        {
            return Some(model);
        }
        let provider = match vendor(name) {
            Some(vendor) => self
                .providers
                .iter()
                .find(|p| p.driver_id().as_str() == vendor),
            None if name.contains('/') => self.providers.iter().find(|p| is_gateway(p)),
            None => None,
        };
        // With one provider there is no doubt about whom to ask, and it knows
        // its models better than the table.
        let only = match self.providers.as_slice() {
            [provider] if vendor(name).is_none() => Some(provider),
            _ => None,
        };
        provider.or(only).map(|provider| Model {
            provider,
            id: wire_id(provider, name),
        })
    }

    /// Everruns' recommended chat model of the first provider that has one.
    fn recommended(&self) -> Option<String> {
        let mut registry = DriverRegistry::new();
        everruns_drivers::register_drivers(&mut registry);
        self.providers.iter().find_map(|provider| {
            let models = registry.recommended_models(&provider.driver_id())?;
            Some(format!("{}/{}", provider.id(), models.chat_model))
        })
    }

    pub(crate) async fn default_model(&self, ctx: &CommandContext<'_>) -> Result<String> {
        let own = files::read_own(ctx, &files::user_dir(ctx).join("default_model.txt")).await?;
        if let Some(name) = own.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()) {
            return Ok(name);
        }
        self.default_model
            .clone()
            .or_else(|| self.allowed.as_ref()?.first().cloned())
            .or_else(|| self.recommended())
            .ok_or_else(|| fail("No default model, use -m MODEL or: llm models default MODEL"))
    }

    /// Known models as `(provider/model, profile)`.
    pub(crate) fn list(&self) -> Vec<(String, Option<ModelProfile>)> {
        if let Some(allowed) = &self.allowed {
            return allowed
                .iter()
                .map(|spec| {
                    let profile = self.find(spec).and_then(|model| model.profile());
                    (spec.clone(), profile)
                })
                .collect();
        }
        self.providers
            .iter()
            .flat_map(|provider| {
                chat_entries(provider).map(move |entry| {
                    (
                        format!("{}/{}", provider.id(), entry.model_id),
                        Some(entry.profile),
                    )
                })
            })
            .collect()
    }
}

/// The id of a model in the provider's profile table.
///
/// A gateway gets the name as written: its own ids differ from the table's.
fn known_id(provider: &Provider, name: &str) -> Option<String> {
    if is_gateway(provider) {
        return None;
    }
    let name = loose(name);
    chat_entries(provider).find_map(|entry| {
        let mut ids = std::iter::once(&entry.model_id).chain(&entry.aliases);
        ids.any(|id| loose(id) == name).then_some(entry.model_id)
    })
}

/// The id to send for a model that this provider is asked for by name.
fn wire_id(provider: &Provider, name: &str) -> String {
    known_id(provider, name).unwrap_or_else(|| match provider.driver_id().as_str() {
        // No Anthropic id has a dot, so this also corrects a model that is not
        // in the table.
        "anthropic" => loose(name),
        _ => name.to_string(),
    })
}

fn aliases_path(ctx: &CommandContext<'_>) -> std::path::PathBuf {
    files::user_dir(ctx).join("aliases.json")
}

/// The script's own aliases.
pub(crate) async fn read_aliases(ctx: &CommandContext<'_>) -> Result<Aliases> {
    let path = aliases_path(ctx);
    let Some(text) = files::read_own(ctx, &path).await? else {
        return Ok(Vec::new());
    };
    let map: std::collections::BTreeMap<String, String> = serde_json::from_str(&text)
        .map_err(|error| fail(format!("Invalid JSON in {}: {error}", path.display())))?;
    Ok(map.into_iter().collect())
}

pub(crate) async fn write_aliases(ctx: &CommandContext<'_>, aliases: &Aliases) -> Result<()> {
    let map: serde_json::Map<String, serde_json::Value> = aliases
        .iter()
        .map(|(alias, model)| (alias.clone(), model.clone().into()))
        .collect();
    let text = format!("{:#}\n", serde_json::Value::Object(map));
    files::write(ctx, &aliases_path(ctx), text.as_bytes()).await
}
