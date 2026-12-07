//! The only file that knows Twilight: connect, register `/openauto`, turn interactions into
//! [`Input`]s and [`Reply`]s back into Discord responses.
//!
//! One shard with no intents: interactions arrive on the gateway whatever the intents, and no
//! privileged intent (message content, members) is needed because nothing reads messages.

use std::sync::Arc;
use std::time::Duration;

use twilight_gateway::{Event, EventTypeFlags, Intents, Shard, ShardId, StreamExt as _};
use twilight_http::Client as HttpClient;
use twilight_http::error::ErrorType;
use twilight_model::application::command::{Command, CommandType};
use twilight_model::application::interaction::modal::ModalInteractionComponent;
use twilight_model::application::interaction::{Interaction, InteractionContextType, InteractionData};
use twilight_model::channel::message::{AllowedMentions, MessageFlags};
use twilight_model::guild::Permissions;
use twilight_model::http::interaction::{InteractionResponse, InteractionResponseData, InteractionResponseType};
use twilight_model::id::Id;
use twilight_model::id::marker::ApplicationMarker;

use crate::access::Caller;
use crate::config::DiscordConfig;
use crate::control::Control;
use crate::flow::{Flow, Input, Reply};
use crate::secrets::SecretStore;
use crate::views::Panel;

pub const COMMAND_NAME: &str = "openauto";

/// Run the bot until the token is refused. Network trouble is retried with a growing pause.
pub async fn run<C: Control, S: SecretStore>(config: DiscordConfig, flow: Flow<C, S>) {
    let flow = Arc::new(flow);
    let http = Arc::new(HttpClient::new(config.token.clone()));
    let mut pause = Duration::from_secs(5);
    let application_id = loop {
        match application_id(&http).await {
            Ok(id) => break id,
            Err(Fatal(reason)) => {
                tracing::error!(%reason, "discord: giving up");
                return;
            }
            Err(Retry(reason)) => {
                tracing::warn!(%reason, retry_in_s = pause.as_secs(), "discord: cannot reach Discord");
                tokio::time::sleep(pause).await;
                pause = (pause * 2).min(Duration::from_secs(300));
            }
        }
    };
    register_command(&http, application_id, config.command_guild_id).await;

    let mut shard = Shard::new(ShardId::ONE, config.token.clone(), Intents::empty());
    tracing::info!(%application_id, "discord: connecting");
    let wanted = EventTypeFlags::INTERACTION_CREATE | EventTypeFlags::READY;
    // The shard reconnects by itself; the stream ends only on a fatal close (bad token, ...).
    while let Some(item) = shard.next_event(wanted).await {
        match item {
            Ok(Event::Ready(ready)) => tracing::info!(bot = %ready.user.name, "discord: ready"),
            Ok(Event::InteractionCreate(interaction)) => {
                let (flow, http) = (flow.clone(), http.clone());
                tokio::spawn(async move { answer(&http, application_id, &flow, interaction.0).await });
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "discord: gateway error"),
        }
    }
    tracing::error!("discord: the gateway closed for good (check the token)");
}

enum Failure {
    Fatal(String),
    Retry(String),
}
use Failure::{Fatal, Retry};

async fn application_id(http: &HttpClient) -> Result<Id<ApplicationMarker>, Failure> {
    let response = http.current_user_application().await.map_err(|error| match error.kind() {
        ErrorType::Unauthorized => Fatal("the bot token was refused".to_owned()),
        _ => Retry(error.to_string()),
    })?;
    let application = response.model().await.map_err(|error| Retry(error.to_string()))?;
    Ok(application.id)
}

#[allow(deprecated)] // `dm_permission` must still be named in the literal; `contexts` replaces it.
fn command() -> Command {
    Command {
        application_id: None,
        // Usable in servers and in a DM with the bot (the allowlist still decides who).
        contexts: Some(vec![InteractionContextType::Guild, InteractionContextType::BotDm]),
        default_member_permissions: None,
        description: "Control the OpenAuto bots on this computer".to_owned(),
        description_localizations: None,
        dm_permission: None,
        guild_id: None,
        id: None,
        integration_types: None,
        kind: CommandType::ChatInput,
        name: COMMAND_NAME.to_owned(),
        name_localizations: None,
        nsfw: None,
        options: Vec::new(),
        version: Id::new(1),
    }
}

async fn register_command(http: &HttpClient, application_id: Id<ApplicationMarker>, guild: Option<u64>) {
    let commands = [command()];
    let client = http.interaction(application_id);
    let result = match guild.and_then(Id::new_checked) {
        Some(guild) => client.set_guild_commands(guild, &commands).await.map(|_| ()),
        None => client.set_global_commands(&commands).await.map(|_| ()),
    };
    match result {
        Ok(()) => tracing::info!(command = COMMAND_NAME, ?guild, "discord: command registered"),
        Err(error) => tracing::warn!(%error, "discord: could not register the command"),
    }
}

/// Who pressed, from the interaction.
pub fn caller(interaction: &Interaction) -> Option<Caller> {
    let user_id = interaction.author_id()?.get();
    let member = interaction.member.as_ref();
    Some(Caller {
        user_id,
        guild_id: interaction.guild_id.map(Id::get),
        role_ids: member.map(|member| member.roles.iter().map(|role| role.get()).collect()).unwrap_or_default(),
        administrator: member
            .and_then(|member| member.permissions)
            .is_some_and(|permissions| permissions.contains(Permissions::ADMINISTRATOR)),
    })
}

/// What was pressed, from the interaction.
pub fn input(interaction: &Interaction) -> Option<Input> {
    match interaction.data.as_ref()? {
        InteractionData::ApplicationCommand(command) => (command.name == COMMAND_NAME).then_some(Input::Command),
        InteractionData::MessageComponent(data) => {
            Some(Input::Component { custom_id: data.custom_id.clone(), values: data.values.clone() })
        }
        InteractionData::ModalSubmit(data) => {
            let mut fields = Vec::new();
            data.components.iter().for_each(|component| collect_fields(component, &mut fields));
            Some(Input::ModalSubmit { custom_id: data.custom_id.clone(), fields })
        }
        _ => None,
    }
}

fn collect_fields(component: &ModalInteractionComponent, out: &mut Vec<(String, String)>) {
    match component {
        ModalInteractionComponent::TextInput(input) => out.push((input.custom_id.clone(), input.value.clone())),
        ModalInteractionComponent::Label(label) => collect_fields(&label.component, out),
        ModalInteractionComponent::ActionRow(row) => row.components.iter().for_each(|child| collect_fields(child, out)),
        _ => {}
    }
}

async fn answer<C: Control, S: SecretStore>(
    http: &HttpClient,
    application_id: Id<ApplicationMarker>,
    flow: &Flow<C, S>,
    interaction: Interaction,
) {
    let (Some(caller), Some(input)) = (caller(&interaction), input(&interaction)) else { return };
    let client = http.interaction(application_id);
    let token = interaction.token.as_str();
    // Never log `input`: a modal submit carries the password.
    tracing::debug!(user = caller.user_id, kind = ?interaction.kind, "discord: interaction");

    if Flow::<C, S>::is_slow(&input) {
        // Acknowledge within Discord's three seconds, show progress, then the result.
        let deferred = InteractionResponse { kind: InteractionResponseType::DeferredUpdateMessage, data: None };
        if let Err(error) = client.create_response(interaction.id, token, &deferred).await {
            tracing::warn!(%error, "discord: could not acknowledge");
            return;
        }
        if let Some(text) = Flow::<C, S>::working_text(&input) {
            edit(http, application_id, token, &crate::views::working(text)).await;
        }
        match flow.handle(&caller, input).await {
            Reply::Message(panel) | Reply::Update(panel) => edit(http, application_id, token, &panel).await,
            Reply::Modal(_) | Reply::Ignore => {}
        }
        return;
    }

    let response = match flow.handle(&caller, input).await {
        Reply::Message(panel) => InteractionResponse {
            kind: InteractionResponseType::ChannelMessageWithSource,
            data: Some(panel_data(panel, true)),
        },
        Reply::Update(panel) => {
            InteractionResponse { kind: InteractionResponseType::UpdateMessage, data: Some(panel_data(panel, false)) }
        }
        Reply::Modal(modal) => InteractionResponse {
            kind: InteractionResponseType::Modal,
            data: Some(InteractionResponseData {
                custom_id: Some(modal.custom_id),
                title: Some(modal.title),
                components: Some(modal.components),
                ..InteractionResponseData::default()
            }),
        },
        Reply::Ignore => return,
    };
    if let Err(error) = client.create_response(interaction.id, token, &response).await {
        tracing::warn!(%error, "discord: could not answer");
    }
}

fn panel_data(panel: Panel, ephemeral: bool) -> InteractionResponseData {
    InteractionResponseData {
        content: Some(panel.content),
        components: Some(panel.components),
        // Names in bold never ping anyone.
        allowed_mentions: Some(AllowedMentions::default()),
        flags: ephemeral.then_some(MessageFlags::EPHEMERAL),
        ..InteractionResponseData::default()
    }
}

async fn edit(http: &HttpClient, application_id: Id<ApplicationMarker>, token: &str, panel: &Panel) {
    let result = http
        .interaction(application_id)
        .update_response(token)
        .content(Some(&panel.content))
        .components(Some(&panel.components))
        .await;
    if let Err(error) = result {
        tracing::warn!(%error, "discord: could not edit the panel");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn interaction(json: serde_json::Value) -> Interaction {
        serde_json::from_value(json).expect("valid interaction")
    }

    fn base(kind: u8, data: serde_json::Value) -> serde_json::Value {
        serde_json::json!({
            "id": "1", "application_id": "2", "type": kind, "token": "t", "version": 1,
            "guild_id": "9", "channel_id": "8", "entitlements": [], "attachment_size_limit": 1,
            "authorizing_integration_owners": {},
            "member": {
                "user": {"id": "42", "username": "furox", "discriminator": "0", "avatar": null},
                "roles": ["55"], "permissions": "8", "deaf": false, "mute": false, "flags": 0,
                "joined_at": "2026-01-01T00:00:00.000000+00:00"
            },
            "data": data
        })
    }

    #[test]
    fn a_member_with_roles_and_administrator_is_read_from_the_interaction() {
        let event = interaction(base(3, serde_json::json!({"custom_id": "oa:setup", "component_type": 2})));
        let caller = caller(&event).unwrap();
        assert_eq!(caller, Caller { user_id: 42, guild_id: Some(9), role_ids: vec![55], administrator: true });
        assert_eq!(input(&event), Some(Input::Component { custom_id: "oa:setup".into(), values: vec![] }));
    }

    #[test]
    fn the_modal_fields_are_read_through_their_labels() {
        let data = serde_json::json!({
            "custom_id": "oa:link",
            "components": [
                {"type": 18, "id": 1, "component": {"type": 4, "id": 2, "custom_id": "username", "value": "ventrilo"}},
                {"type": 18, "id": 3, "component": {"type": 4, "id": 4, "custom_id": "password", "value": "pw"}}
            ]
        });
        let event = interaction(base(5, data));
        assert_eq!(
            input(&event),
            Some(Input::ModalSubmit {
                custom_id: "oa:link".into(),
                fields: vec![("username".into(), "ventrilo".into()), ("password".into(), "pw".into())],
            })
        );
    }

    #[test]
    fn the_slash_command_is_ours_only_by_name() {
        let ours = interaction(base(2, serde_json::json!({"id": "5", "name": "openauto", "type": 1})));
        assert_eq!(input(&ours), Some(Input::Command));
        let other = interaction(base(2, serde_json::json!({"id": "5", "name": "other", "type": 1})));
        assert_eq!(input(&other), None);
    }

    #[test]
    fn the_command_serialises_as_a_chat_command_without_options() {
        let value = serde_json::to_value(command()).unwrap();
        assert_eq!(value["name"], "openauto");
        assert_eq!(value["type"], 1);
    }
}
