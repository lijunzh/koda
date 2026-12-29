//! Speech recognition on this computer, one for the whole server: the model
//! ([`model`]) that the program for it needs.

mod model;

use std::path::{Path, PathBuf};

use koda_protocol::ServerNotification;
use koda_protocol::dictation::{
    DictationModel, DictationModelUpdatedNotification, DictationResponse,
};

/// The program that turns speech into text, beside `koda`.
const PROGRAM: &str = "koda-dictation";

/// Sends every client a notification.
pub(crate) type Tell = Box<dyn Fn(ServerNotification) + Send + Sync>;

pub(crate) struct Recognition {
    program: Option<PathBuf>,
    model: model::Model,
}

impl Recognition {
    /// For a Koda whose folder is `koda_home`.
    pub(crate) fn new(koda_home: &Path, tell: Tell) -> Self {
        let tell = move |model: DictationModel| {
            tell(ServerNotification::DictationModelUpdated(
                DictationModelUpdatedNotification { model },
            ));
        };
        Self {
            program: program(),
            model: model::Model::new(koda_home.join("dictation"), model::files(), Box::new(tell)),
        }
    }

    pub(crate) fn read(&self) -> DictationResponse {
        self.with(self.model.now())
    }

    pub(crate) fn download(&self) -> DictationResponse {
        self.with(self.model.download())
    }

    pub(crate) async fn cancel(&self) -> DictationResponse {
        self.with(self.model.cancel().await)
    }

    fn with(&self, model: DictationModel) -> DictationResponse {
        DictationResponse {
            supported: self.program.is_some(),
            model,
        }
    }
}

/// Where the program is, if this Koda came with it. `KODA_DICTATION_PROGRAM` names
/// another, for tests.
fn program() -> Option<PathBuf> {
    if let Some(instead) = koda_config::runtime_env::get("KODA_DICTATION_PROGRAM") {
        return Some(PathBuf::from(instead));
    }
    // Homebrew's `koda` is a link to where both are.
    let koda = std::env::current_exe().ok()?.canonicalize().ok()?;
    let beside = koda.with_file_name(PROGRAM);
    beside.is_file().then_some(beside)
}
