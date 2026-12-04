//! The user's next prompt, suggested after their turn as Claude Code's
//! prompt suggestions are ([`koda_core::prompt_suggestion`]): asked in the
//! background once `turn/completed` is out, and sent as
//! `session/promptSuggestion` unless the next turn started first.

use std::sync::Arc;

use koda_core::config::KodaConfig;
use koda_protocol::server::ServerNotification;
use koda_protocol::turn::SessionPromptSuggestionNotification;
use tokio_util::sync::CancellationToken;

use super::sink::HostSink;

/// Ask for the suggestion after `turn_id`, from the turn's own request.
/// The token returned stops it: a turn that starts drops it.
pub(super) fn ask(
    request: koda_core::prompt_suggestion::Request,
    config: &KodaConfig,
    sink: Arc<HostSink>,
    session_id: String,
    turn_id: String,
) -> CancellationToken {
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    // A provider of its own, on the session's: the task outlives the
    // turn's borrow of the session's. The provider's prompt cache is the
    // server's, so the request still finds the turn's prefix there.
    let provider = koda_core::providers::create_provider(&config.provider_settings());
    tokio::spawn(async move {
        let Some(suggestion) =
            koda_core::prompt_suggestion::suggest(provider.as_ref(), request, &stop).await
        else {
            return;
        };
        if stop.is_cancelled() {
            return;
        }
        sink.notify(ServerNotification::SessionPromptSuggestion(
            SessionPromptSuggestionNotification {
                session_id,
                turn_id,
                suggestion,
            },
        ));
    });
    cancel
}
