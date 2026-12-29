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
use koda_state::db::Database;

pub(crate) use speech::Send;

/// The program that turns speech into text, beside `koda`.
const PROGRAM: &str = "koda-dictation";

/// Sends every client a notification.
pub(crate) type Tell = Box<dyn Fn(ServerNotification) + std::marker::Send + Sync>;

pub(crate) struct Recognition {
    model: model::Model,
    /// The dictations; `None` where this Koda came without the program.
    speech: Option<Arc<speech::Speech>>,
    /// Where Koda's projects are.
    db: Option<Database>,
}

impl Recognition {
    /// For a Koda whose folder is `koda_home`.
    pub(crate) fn new(koda_home: &Path, db: Option<Database>, tell: Tell) -> Self {
        let (folder, files) = (koda_home.join("dictation"), model::files());
        let speech = program().map(|path| {
            let args = model::places(&folder, &files);
            Arc::new(speech::Speech::new(speech::Program { path, args }))
        });
        let tell = move |model: DictationModel| {
            tell(ServerNotification::DictationModelUpdated(
                DictationModelUpdatedNotification { model },
            ));
        };
        // It is likely to be used now.
        let first = speech.clone();
        let came = move || {
            if let Some(speech) = &first {
                speech.prepare();
            }
        };
        let model = model::Model::new(folder, files, Box::new(tell), Box::new(came));
        Self { model, speech, db }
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
        let of_folder = async {
            match &params.cwd {
                Some(folder) => project::names(Path::new(folder)).await,
                None => project::Names::default(),
            }
        };
        let project = async {
            let (db, id) = (self.db.as_ref()?, params.project_id.as_ref()?);
            Some(db.get_project(id).await.ok()??.project.name)
        };
        let (mut names, project) = tokio::join!(of_folder, project);
        if let Some(name) = project.filter(|name| !names.own.contains(name)) {
            // Behind the folder's, before its parts'.
            names.own.insert(names.own.len().min(1), name);
        }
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

/// The oldest macOS that the program runs on, as `scripts/build_dictation.sh` builds it.
#[cfg(target_os = "macos")]
const OLDEST_MACOS: (u32, u32) = (13, 3);

/// Where the program is, if this Koda came with it and it runs here.
/// `KODA_DICTATION_PROGRAM` names another, for tests; empty, there is none.
fn program() -> Option<PathBuf> {
    if let Some(instead) = koda_config::runtime_env::get("KODA_DICTATION_PROGRAM") {
        return (!instead.is_empty()).then(|| PathBuf::from(instead));
    }
    #[cfg(target_os = "macos")]
    if macos().is_some_and(|here| here < OLDEST_MACOS) {
        return None;
    }
    // Homebrew's `koda` is a link to where both are.
    let koda = std::env::current_exe().ok()?.canonicalize().ok()?;
    let beside = koda.with_file_name(PROGRAM);
    beside.is_file().then_some(beside)
}

/// The version of macOS, such as 13.3.
#[cfg(target_os = "macos")]
fn macos() -> Option<(u32, u32)> {
    let mut text = [0_u8; 32];
    let mut length = text.len();
    // SAFETY: the name ends with a null, and `length` is how much `text` holds.
    let failed = unsafe {
        libc::sysctlbyname(
            c"kern.osproductversion".as_ptr(),
            text.as_mut_ptr().cast(),
            &raw mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    let text = std::ffi::CStr::from_bytes_until_nul(&text).ok()?;
    (failed == 0).then(|| version(text.to_str().ok()?))?
}

#[cfg(target_os = "macos")]
fn version(text: &str) -> Option<(u32, u32)> {
    let mut parts = text.split('.').map(str::parse);
    let first = parts.next()?.ok()?;
    Some((first, parts.next().and_then(Result::ok).unwrap_or(0)))
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn the_macos_that_is_too_old_for_the_program_is_told_apart() {
        for (text, is_too_old) in [
            ("13.2.1", true),
            ("12.7", true),
            ("13.3", false),
            ("14", false),
            ("27.3.1", false),
        ] {
            assert_eq!(version(text).unwrap() < OLDEST_MACOS, is_too_old, "{text}");
        }
        assert_eq!(version("?"), None);
        let said = std::process::Command::new("sw_vers")
            .arg("-productVersion")
            .output()
            .unwrap();
        let said = String::from_utf8(said.stdout).unwrap();
        assert_eq!(macos(), version(said.trim()));
        // The script that builds the program says the same.
        let script = include_str!("../../../scripts/build_dictation.sh");
        let (first, second) = OLDEST_MACOS;
        assert!(script.contains(&format!("oldest={first}.{second}\n")));
    }
}
