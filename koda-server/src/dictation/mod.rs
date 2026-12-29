//! Speech recognition on this computer, one for the whole server: the model
//! ([`model`]) that the program for it needs, and the dictations that it turns into
//! text ([`speech`]), with the names that may be said in them ([`project`]).

mod model;
mod project;
mod speech;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use koda_protocol::ServerNotification;
use koda_protocol::dictation::{
    DictationModel, DictationModelState, DictationModelUpdatedNotification, DictationResponse,
    DictationStartParams, DictationStartResponse,
};
use koda_protocol::rpc::{ErrorObject, codes};

pub(crate) use speech::Send;

/// The program that turns speech into text, beside `koda`.
const PROGRAM: &str = "koda-dictation";

/// Sends every client a notification.
pub(crate) type Tell = Box<dyn Fn(ServerNotification) + std::marker::Send + Sync>;

pub(crate) struct Recognition {
    model: model::Model,
    /// The dictations; `None` where this Koda came without the program.
    speech: Option<Arc<speech::Speech>>,
}

impl Recognition {
    /// For a Koda whose folder is `koda_home`.
    pub(crate) fn new(koda_home: &Path, tell: Tell) -> Self {
        let (folder, files) = (koda_home.join("dictation"), model::files());
        let speech = program().map(|path| {
            let args = model::places(&folder, &files);
            Arc::new(speech::Speech::new(speech::Program { path, args }))
        });
        let first = speech.clone();
        let tell = move |model: DictationModel| {
            // It has just come, and is likely to be used.
            if let Some(speech) = first
                .as_ref()
                .filter(|_| model.state == DictationModelState::Ready)
            {
                speech.prepare();
            }
            tell(ServerNotification::DictationModelUpdated(
                DictationModelUpdatedNotification { model },
            ));
        };
        let model = model::Model::new(folder, files, Box::new(tell));
        Self { model, speech }
    }

    pub(crate) fn read(&self) -> DictationResponse {
        self.with(self.model.now())
    }

    pub(crate) async fn download(&self) -> Result<DictationResponse, ErrorObject> {
        self.speech()?;
        Ok(self.with(self.model.download().await))
    }

    /// Whether it does something that the server shouldn't end in the middle of.
    pub(crate) fn is_busy(&self) -> bool {
        self.model.is_downloading()
    }

    pub(crate) async fn cancel(&self) -> DictationResponse {
        self.with(self.model.cancel().await)
    }

    /// Begin a dictation of `connection`, whose number this is; `send` tells it the
    /// words. To be followed by [`Recognition::named`].
    pub(crate) fn begin(&self, connection: u64, send: Send) -> Result<u64, ErrorObject> {
        let speech = self.speech()?;
        if self.model.now().state != DictationModelState::Ready {
            let why = "the model for dictation isn't here";
            return Err(ErrorObject::new(codes::INVALID_REQUEST, why));
        }
        speech.begin(connection, send)
    }

    /// Say what dictation `id` is about, which answers `dictation/start`.
    pub(crate) async fn named(
        &self,
        id: u64,
        params: DictationStartParams,
    ) -> Result<DictationStartResponse, ErrorObject> {
        let names = match &params.cwd {
            Some(folder) => project::names(Path::new(folder)).await,
            None => project::Names::default(),
        };
        if !self.speech()?.named(id, &names) {
            let why = "the dictation couldn't begin";
            return Err(ErrorObject::new(codes::INVALID_REQUEST, why));
        }
        Ok(DictationStartResponse {
            dictation_id: id.to_string(),
        })
    }

    pub(crate) fn speech(&self) -> Result<&speech::Speech, ErrorObject> {
        let why = "this Koda can't turn speech into text";
        let speech = self.speech.as_deref();
        speech.ok_or_else(|| ErrorObject::new(codes::INVALID_REQUEST, why))
    }

    /// `connection` is gone.
    pub(crate) fn leave(&self, connection: u64) {
        if let Some(speech) = &self.speech {
            speech.leave(connection);
        }
    }

    fn with(&self, model: DictationModel) -> DictationResponse {
        DictationResponse {
            supported: self.speech.is_some(),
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
