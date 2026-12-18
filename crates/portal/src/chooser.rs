//! The UI-facing side of the FileChooser backend: typed requests, the reply one-shot and the
//! [`ChooserUi`] trait the application implements.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use zbus::{OwnedVariant, Variant};

use crate::dbusval::{as_array, as_bool, as_bytes, as_fields, as_str, as_u32};
use crate::glob::glob_match_ci;
use crate::uri::{
    UriError, decode_byte_path, file_uri_to_path, normalize_absolute, path_to_file_uri,
};
use crate::window::ParentWindow;

/// Which portal method a request came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChooserKind {
    /// `OpenFile`: pick one or more existing files (or folders with
    /// [`ChooserOptions::directory`]).
    Open,
    /// `SaveFile`: pick a name and location for one new file.
    Save,
    /// `SaveFiles`: pick a folder to save [`ChooserOptions::files`] into.
    SaveFiles,
}

impl ChooserKind {
    /// The D-Bus method name.
    pub fn method_name(self) -> &'static str {
        match self {
            Self::Open => "OpenFile",
            Self::Save => "SaveFile",
            Self::SaveFiles => "SaveFiles",
        }
    }
}

/// Identifies one chooser request: the object path of its `org.freedesktop.impl.portal.Request`
/// object. Unique among the requests that are open at the same time.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RequestId(pub(crate) String);

impl RequestId {
    /// The request handle object path.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One pattern of a [`FileFilter`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FilterPattern {
    /// A shell glob matched case-insensitively against the file name, e.g. `*.png`.
    Glob(String),
    /// A MIME type such as `image/png`, or a whole media type such as `image/*`.
    MimeType(String),
}

/// A named file filter (`(sa(us))` on the wire).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FileFilter {
    /// User-visible name, e.g. "Images".
    pub name: String,
    /// The patterns; a file matches the filter when it matches any of them.
    pub patterns: Vec<FilterPattern>,
}

impl FileFilter {
    /// Whether a file matches this filter.
    ///
    /// `file_name` is the display name; `mime_types` are the file's MIME type followed by the
    /// types it is a subclass of (from shared-mime-info), so that a `text/plain` filter also
    /// accepts `text/x-python`. Folders should always be shown regardless of filters; that is
    /// the caller's decision.
    pub fn matches(&self, file_name: &str, mime_types: &[&str]) -> bool {
        self.patterns.iter().any(|p| match p {
            FilterPattern::Glob(glob) => glob_match_ci(glob, file_name),
            FilterPattern::MimeType(want) => mime_types.iter().any(|have| mime_matches(want, have)),
        })
    }

    fn from_variant(v: &Variant<'_>) -> Option<Self> {
        let fields = as_fields(v)?;
        let [name, patterns] = fields else {
            return None;
        };
        let name = as_str(name)?.to_owned();
        let patterns = as_array(patterns)?
            .iter()
            .map(|p| {
                let [kind, pattern] = as_fields(p)? else {
                    return None;
                };
                let pattern = as_str(pattern)?.to_owned();
                match as_u32(kind)? {
                    0 => Some(FilterPattern::Glob(pattern)),
                    1 => Some(FilterPattern::MimeType(pattern)),
                    _ => None,
                }
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self { name, patterns })
    }

    /// The wire form `(sa(us))`.
    pub(crate) fn to_wire(&self) -> (String, Vec<(u32, String)>) {
        let patterns = self
            .patterns
            .iter()
            .map(|p| match p {
                FilterPattern::Glob(g) => (0u32, g.clone()),
                FilterPattern::MimeType(m) => (1u32, m.clone()),
            })
            .collect();
        (self.name.clone(), patterns)
    }
}

fn mime_matches(want: &str, have: &str) -> bool {
    if want.eq_ignore_ascii_case(have) {
        return true;
    }
    match want.strip_suffix("/*") {
        Some(media) => have
            .split_once('/')
            .is_some_and(|(m, _)| m.eq_ignore_ascii_case(media)),
        None => want == "*/*" || want == "*",
    }
}

/// An extra control in the chooser (`(ssa(ss)s)` on the wire).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Choice {
    /// Identifier returned in the results.
    pub id: String,
    /// User-visible label.
    pub label: String,
    /// `(id, label)` pairs for a combo box; empty for a check box.
    pub options: Vec<(String, String)>,
    /// The initially selected option id, or `"true"`/`"false"` for a check box (an empty
    /// string means unchecked / the first option).
    pub initial: String,
}

impl Choice {
    /// A choice without options is a check box.
    pub fn is_checkbox(&self) -> bool {
        self.options.is_empty()
    }

    /// The initial value as it would be reported back: for a check box `"true"` or `"false"`,
    /// for a combo box the initial id if it is one of the options, else the first option.
    pub fn initial_value(&self) -> String {
        if self.is_checkbox() {
            if self.initial == "true" {
                "true"
            } else {
                "false"
            }
            .to_owned()
        } else if self.options.iter().any(|(id, _)| *id == self.initial) {
            self.initial.clone()
        } else {
            self.options[0].0.clone()
        }
    }

    /// Whether `value` is an acceptable answer for this choice.
    pub fn accepts(&self, value: &str) -> bool {
        if self.is_checkbox() {
            value == "true" || value == "false"
        } else {
            self.options.iter().any(|(id, _)| id == value)
        }
    }

    fn from_variant(v: &Variant<'_>) -> Option<Self> {
        let [id, label, options, initial] = as_fields(v)? else {
            return None;
        };
        let options = as_array(options)?
            .iter()
            .map(|o| {
                let [id, label] = as_fields(o)? else {
                    return None;
                };
                Some((as_str(id)?.to_owned(), as_str(label)?.to_owned()))
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            id: as_str(id)?.to_owned(),
            label: as_str(label)?.to_owned(),
            options,
            initial: as_str(initial)?.to_owned(),
        })
    }
}

/// The options of a request, parsed from the `a{sv}` argument.
///
/// Options that do not apply to the request's [`ChooserKind`] are left at their defaults even if
/// the caller sent them; options with the wrong D-Bus type are ignored (and logged).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChooserOptions {
    /// The token the application chose for the request handle (informational).
    pub handle_token: Option<String>,
    /// Label for the accept button (may contain a `_` mnemonic).
    pub accept_label: Option<String>,
    /// Whether the dialog should be modal to its parent. Defaults to `true`.
    pub modal: bool,
    /// Open only: allow selecting more than one item.
    pub multiple: bool,
    /// Open only: select folders instead of files.
    pub directory: bool,
    /// Open/Save: the filters to offer.
    pub filters: Vec<FileFilter>,
    /// Open/Save: the filter to select initially. If `filters` is non-empty it should be one of
    /// them; if `filters` is empty it applies unconditionally.
    pub current_filter: Option<FileFilter>,
    /// Extra combo boxes and check boxes.
    pub choices: Vec<Choice>,
    /// Save only: suggested file name.
    pub current_name: Option<String>,
    /// Suggested folder to start in (Open since interface version 4, Save, SaveFiles).
    pub current_folder: Option<PathBuf>,
    /// Save only: the file being saved ("Save As" of an existing file).
    pub current_file: Option<PathBuf>,
    /// SaveFiles only: names of the files to be saved, in order.
    pub files: Vec<OsString>,
}

impl Default for ChooserOptions {
    fn default() -> Self {
        Self {
            handle_token: None,
            accept_label: None,
            modal: true,
            multiple: false,
            directory: false,
            filters: Vec::new(),
            current_filter: None,
            choices: Vec::new(),
            current_name: None,
            current_folder: None,
            current_file: None,
            files: Vec::new(),
        }
    }
}

impl ChooserOptions {
    /// Parses the `a{sv}` options of a request of `kind`.
    pub fn parse(kind: ChooserKind, options: &HashMap<String, OwnedVariant>) -> Self {
        let mut out = Self::default();
        let open = kind == ChooserKind::Open;
        let save = kind == ChooserKind::Save;
        let save_files = kind == ChooserKind::SaveFiles;
        for (key, value) in options {
            let value: &Variant<'_> = value;
            let ok = match key.as_str() {
                "handle_token" => as_str(value).map(|s| out.handle_token = Some(s.to_owned())),
                "accept_label" => as_str(value).map(|s| out.accept_label = Some(s.to_owned())),
                "modal" => as_bool(value).map(|b| out.modal = b),
                "multiple" if open => as_bool(value).map(|b| out.multiple = b),
                "directory" if open => as_bool(value).map(|b| out.directory = b),
                "filters" if open || save => as_array(value).map(|list| {
                    out.filters = list.iter().filter_map(FileFilter::from_variant).collect();
                }),
                "current_filter" if open || save => {
                    FileFilter::from_variant(value).map(|f| out.current_filter = Some(f))
                }
                "choices" => as_array(value).map(|list| {
                    out.choices = list
                        .iter()
                        .filter_map(Choice::from_variant)
                        .filter(|c| !c.id.is_empty())
                        .collect();
                }),
                "current_name" if save => {
                    as_str(value).map(|s| out.current_name = Some(s.to_owned()))
                }
                "current_folder" => as_bytes(value).map(|b| out.current_folder = absolute(&b)),
                "current_file" if save => as_bytes(value).map(|b| out.current_file = absolute(&b)),
                "files" if save_files => as_array(value).map(|list| {
                    out.files = list
                        .iter()
                        .filter_map(as_bytes)
                        .filter_map(|b| decode_byte_path(&b))
                        .map(PathBuf::into_os_string)
                        .collect();
                }),
                _ => Some(()),
            };
            if ok.is_none() {
                log::warn!(
                    "portal {}: ignoring option {key:?} with unexpected type {}",
                    kind.method_name(),
                    value.value_signature()
                );
            }
        }
        out
    }

    /// For [`ChooserKind::SaveFiles`]: the URIs of [`files`](Self::files) inside `folder`, in
    /// order. Fails if `folder` is not an absolute path or a file name is not a single plain
    /// path component (so a name like `../x` or `a/b` can never escape the chosen folder).
    pub fn save_files_uris(&self, folder: &Path) -> Result<Vec<String>, UriError> {
        let folder = normalize_absolute(folder)?;
        self.files
            .iter()
            .map(|name| {
                if !is_plain_file_name(name) {
                    return Err(UriError::Malformed(name.to_string_lossy().into_owned()));
                }
                path_to_file_uri(&folder.join(name))
            })
            .collect()
    }
}

fn absolute(bytes: &[u8]) -> Option<PathBuf> {
    decode_byte_path(bytes).and_then(|p| normalize_absolute(&p).ok())
}

fn is_plain_file_name(name: &std::ffi::OsStr) -> bool {
    let b = name.as_bytes();
    !b.is_empty() && b != b"." && b != b".." && !b.contains(&b'/')
}

/// A file chooser request handed to the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChooserRequest {
    /// Identifies the request; [`ChooserUi::cancel`] refers to it.
    pub id: RequestId,
    /// Which method was called.
    pub kind: ChooserKind,
    /// The calling application's id as determined by xdg-desktop-portal (may be empty for
    /// unsandboxed applications it cannot identify). Use it to remember the last folder per
    /// application; never use it to grant access.
    pub app_id: String,
    /// The window to be transient for.
    pub parent: ParentWindow,
    /// The dialog title.
    pub title: String,
    /// Parsed options.
    pub options: ChooserOptions,
}

/// What the user picked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Picked {
    /// `file://` URIs of the picked items: one for Save, one per requested file for SaveFiles,
    /// one or more (with `multiple`) for Open.
    pub uris: Vec<String>,
    /// `(choice id, value)` pairs. Choices the UI leaves out are reported with their initial
    /// value; unknown ids and invalid values are dropped.
    pub choices: Vec<(String, String)>,
    /// The filter that was selected when the user accepted (Open/Save).
    pub current_filter: Option<FileFilter>,
}

impl Picked {
    /// A result with the given URIs.
    pub fn uris(uris: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            uris: uris.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }

    /// A result with the given absolute local paths.
    pub fn paths<P: AsRef<Path>>(paths: impl IntoIterator<Item = P>) -> Result<Self, UriError> {
        let uris = paths
            .into_iter()
            .map(|p| path_to_file_uri(p.as_ref()))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            uris,
            ..Self::default()
        })
    }

    /// Adds a choice value.
    pub fn with_choice(mut self, id: impl Into<String>, value: impl Into<String>) -> Self {
        self.choices.push((id.into(), value.into()));
        self
    }

    /// Sets the selected filter.
    pub fn with_current_filter(mut self, filter: FileFilter) -> Self {
        self.current_filter = Some(filter);
        self
    }
}

/// How a request ended, as seen by the backend task.
#[derive(Debug)]
pub(crate) enum Outcome {
    Picked(Picked),
    Cancelled,
    Failed,
    /// `Request.Close` from the caller.
    Closed,
    /// The caller disconnected from the bus.
    CallerGone,
}

/// The one-shot answer to a [`ChooserRequest`].
///
/// Answer exactly once with [`picked`](Self::picked), [`cancelled`](Self::cancelled) or
/// [`failed`](Self::failed). Dropping it unanswered ends the request with response 2 ("other").
/// It can be moved to any thread.
pub struct ChooserReply {
    id: RequestId,
    tx: Option<async_channel::Sender<Outcome>>,
}

impl fmt::Debug for ChooserReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChooserReply")
            .field("id", &self.id)
            .field("answered", &self.tx.is_none())
            .finish()
    }
}

impl ChooserReply {
    pub(crate) fn new(id: RequestId, tx: async_channel::Sender<Outcome>) -> Self {
        Self { id, tx: Some(tx) }
    }

    /// The request this answers.
    pub fn id(&self) -> &RequestId {
        &self.id
    }

    /// Whether the request has already ended (closed by the application, or the application
    /// vanished); answering is then a no-op and the UI should close its window.
    pub fn is_closed(&self) -> bool {
        self.tx
            .as_ref()
            .is_none_or(|tx| tx.is_closed() || tx.is_full())
    }

    /// The user accepted (response 0). The backend validates the result: non-`file://` URIs,
    /// relative paths, `..` components or a wrong number of URIs turn it into response 2.
    pub fn picked(mut self, picked: Picked) {
        self.send(Outcome::Picked(picked));
    }

    /// The user cancelled (response 1).
    pub fn cancelled(mut self) {
        self.send(Outcome::Cancelled);
    }

    /// The chooser could not be shown or failed (response 2).
    pub fn failed(mut self) {
        self.send(Outcome::Failed);
    }

    fn send(&mut self, outcome: Outcome) {
        if let Some(tx) = self.tx.take() {
            // A full or closed channel means the request already ended (Close won the race).
            let _ = tx.try_send(outcome);
        }
    }
}

impl Drop for ChooserReply {
    fn drop(&mut self) {
        self.send(Outcome::Failed);
    }
}

/// Implemented by the application to show file choosers.
///
/// Both methods are called on a D-Bus worker thread and must return promptly: hand the request
/// to the UI thread (and wake its event loop) and answer the [`ChooserReply`] later, from any
/// thread. Do not call `zbus::block_on` from them.
pub trait ChooserUi: Send + Sync + 'static {
    /// Show a chooser for `request`, answering through `reply`.
    fn open(&self, request: ChooserRequest, reply: ChooserReply);

    /// The application closed the request (or disconnected) before the user answered: close the
    /// chooser without answering. Answering afterwards is harmless.
    fn cancel(&self, id: &RequestId);
}

/// An event delivered by [`ChannelUi`].
#[derive(Debug)]
pub enum ChooserEvent {
    /// Show a chooser.
    Open(Box<ChooserRequest>, ChooserReply),
    /// Close the chooser of this request.
    Cancel(RequestId),
}

/// A [`ChooserUi`] that forwards everything into a channel, for applications that prefer to
/// poll from their event loop. `wake` is called after each event is queued (pass the event
/// loop's waker).
pub struct ChannelUi {
    tx: mpsc::Sender<ChooserEvent>,
    wake: Box<dyn Fn() + Send + Sync>,
}

impl ChannelUi {
    /// Creates the adapter and the receiving end.
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> (Self, mpsc::Receiver<ChooserEvent>) {
        let (tx, rx) = mpsc::channel();
        (
            Self {
                tx,
                wake: Box::new(wake),
            },
            rx,
        )
    }
}

impl ChooserUi for ChannelUi {
    fn open(&self, request: ChooserRequest, reply: ChooserReply) {
        // If the receiver is gone the event (and with it the reply) is dropped, which answers
        // the request with response 2.
        let _ = self.tx.send(ChooserEvent::Open(Box::new(request), reply));
        (self.wake)();
    }

    fn cancel(&self, id: &RequestId) {
        let _ = self.tx.send(ChooserEvent::Cancel(id.clone()));
        (self.wake)();
    }
}

/// The validated `results` of a successful request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Results {
    pub uris: Vec<String>,
    pub choices: Vec<(String, String)>,
    pub current_filter: Option<FileFilter>,
}

impl Results {
    pub(crate) fn into_wire(self) -> HashMap<String, OwnedVariant> {
        let mut map = HashMap::new();
        let mut put = |key: &str, value: Variant<'_>| match OwnedVariant::try_from(value) {
            Ok(v) => {
                map.insert(key.to_owned(), v);
            }
            Err(e) => log::error!("portal: cannot encode result {key}: {e}"),
        };
        put("uris", Variant::from(self.uris));
        put("choices", Variant::from(self.choices));
        if let Some(filter) = self.current_filter {
            put("current_filter", Variant::from(filter.to_wire()));
        }
        map
    }
}

/// Checks a UI answer against the request. This is the security boundary of the backend: it
/// only lets through local absolute `file://` URIs without `..`, in the number the request
/// allows, re-encoded canonically; choices and the filter are restricted to what the
/// application offered.
pub(crate) fn validate(request: &ChooserRequest, picked: Picked) -> Result<Results, String> {
    let opts = &request.options;
    let mut paths = Vec::with_capacity(picked.uris.len());
    for uri in &picked.uris {
        let path = file_uri_to_path(uri).map_err(|e| e.to_string())?;
        let path = normalize_absolute(&path).map_err(|e| e.to_string())?;
        if path == Path::new("/") && request.kind != ChooserKind::Open {
            return Err("cannot save to the root directory itself".into());
        }
        paths.push(path);
    }
    match request.kind {
        ChooserKind::Open => {
            if paths.is_empty() {
                return Err("no item picked".into());
            }
            if paths.len() > 1 && !opts.multiple {
                return Err(format!(
                    "{} items picked but multiple is false",
                    paths.len()
                ));
            }
        }
        ChooserKind::Save => {
            if paths.len() != 1 {
                return Err(format!(
                    "SaveFile needs exactly one URI, got {}",
                    paths.len()
                ));
            }
        }
        ChooserKind::SaveFiles => {
            if paths.len() != opts.files.len() {
                return Err(format!(
                    "SaveFiles needs {} URIs, got {}",
                    opts.files.len(),
                    paths.len()
                ));
            }
            let mut parents = paths.iter().map(|p| p.parent());
            if let Some(first) = parents.next()
                && parents.any(|p| p != first)
            {
                return Err("SaveFiles URIs are not all in one folder".into());
            }
        }
    }
    let uris = paths
        .iter()
        .map(|p| path_to_file_uri(p).map_err(|e| e.to_string()))
        .collect::<Result<Vec<_>, _>>()?;

    let choices = opts
        .choices
        .iter()
        .map(|choice| {
            let answered = picked
                .choices
                .iter()
                .rev()
                .find(|(id, _)| *id == choice.id)
                .map(|(_, v)| v.as_str());
            let value = match answered {
                Some(v) if choice.accepts(v) => v.to_owned(),
                Some(v) => {
                    log::warn!("portal: invalid value {v:?} for choice {:?}", choice.id);
                    choice.initial_value()
                }
                None => choice.initial_value(),
            };
            (choice.id.clone(), value)
        })
        .collect();

    let current_filter = match (request.kind, picked.current_filter) {
        (ChooserKind::SaveFiles, _) | (_, None) => None,
        (_, Some(f)) => {
            if opts.filters.contains(&f) || opts.current_filter.as_ref() == Some(&f) {
                Some(f)
            } else {
                log::warn!(
                    "portal: dropping current_filter {:?} that was not offered",
                    f.name
                );
                None
            }
        }
    };

    Ok(Results {
        uris,
        choices,
        current_filter,
    })
}

/// Encodes a list of file names as the `files` option (`aay`), for clients and tests.
pub fn encode_file_names(names: &[OsString]) -> Vec<Vec<u8>> {
    names
        .iter()
        .map(|n| {
            let mut v = n.clone().into_vec();
            v.push(0);
            v
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ov(v: Variant<'_>) -> OwnedVariant {
        OwnedVariant::try_from(v).unwrap()
    }

    fn images() -> FileFilter {
        FileFilter {
            name: "Images".into(),
            patterns: vec![
                FilterPattern::Glob("*.png".into()),
                FilterPattern::MimeType("image/*".into()),
            ],
        }
    }

    fn opts(kind: ChooserKind, entries: Vec<(&str, Variant<'_>)>) -> ChooserOptions {
        let map = entries
            .into_iter()
            .map(|(k, v)| (k.to_owned(), ov(v)))
            .collect();
        ChooserOptions::parse(kind, &map)
    }

    fn request(kind: ChooserKind, options: ChooserOptions) -> ChooserRequest {
        ChooserRequest {
            id: RequestId("/r/1".into()),
            kind,
            app_id: "org.example.App".into(),
            parent: ParentWindow::None,
            title: "t".into(),
            options,
        }
    }

    #[test]
    fn parses_all_options() {
        let o = opts(
            ChooserKind::Open,
            vec![
                ("handle_token", Variant::from("tok")),
                ("accept_label", Variant::from("_Open")),
                ("modal", Variant::from(false)),
                ("multiple", Variant::from(true)),
                ("directory", Variant::from(true)),
                ("filters", Variant::from(vec![images().to_wire()])),
                ("current_filter", Variant::from(images().to_wire())),
                (
                    "choices",
                    Variant::from(vec![
                        (
                            "enc".to_owned(),
                            "Encoding".to_owned(),
                            vec![("utf8".to_owned(), "UTF-8".to_owned())],
                            "utf8".to_owned(),
                        ),
                        (
                            "ro".to_owned(),
                            "Read only".to_owned(),
                            vec![],
                            "true".to_owned(),
                        ),
                    ]),
                ),
                ("current_folder", Variant::from(b"/tmp/x\0".to_vec())),
                ("current_name", Variant::from("ignored for open")),
                ("bogus", Variant::from(1u32)),
                ("multiple", Variant::from(true)),
            ],
        );
        assert_eq!(o.handle_token.as_deref(), Some("tok"));
        assert_eq!(o.accept_label.as_deref(), Some("_Open"));
        assert!(!o.modal && o.multiple && o.directory);
        assert_eq!(o.filters, vec![images()]);
        assert_eq!(o.current_filter, Some(images()));
        assert_eq!(o.choices.len(), 2);
        assert!(o.choices[1].is_checkbox());
        assert_eq!(o.current_folder, Some(PathBuf::from("/tmp/x")));
        assert_eq!(o.current_name, None);
    }

    #[test]
    fn wrong_types_and_relative_folders_are_ignored() {
        let o = opts(
            ChooserKind::Save,
            vec![
                ("modal", Variant::from("yes")),
                ("current_folder", Variant::from(b"relative\0".to_vec())),
                ("current_file", Variant::from(b"/a/../b\0".to_vec())),
                ("multiple", Variant::from(true)),
                ("current_name", Variant::from("x.txt")),
            ],
        );
        assert!(o.modal);
        assert!(!o.multiple);
        assert_eq!(o.current_folder, None);
        assert_eq!(o.current_file, None);
        assert_eq!(o.current_name.as_deref(), Some("x.txt"));
    }

    #[test]
    fn filter_matching() {
        let f = images();
        assert!(f.matches("A.PNG", &[]));
        assert!(f.matches("a.jpg", &["image/jpeg"]));
        assert!(!f.matches("a.txt", &["text/plain"]));
        let text = FileFilter {
            name: "Text".into(),
            patterns: vec![FilterPattern::MimeType("text/plain".into())],
        };
        assert!(text.matches("x.py", &["text/x-python", "text/plain"]));
    }

    #[test]
    fn validation_limits_results() {
        let o = ChooserOptions {
            choices: vec![
                Choice {
                    id: "c".into(),
                    label: "C".into(),
                    options: vec![("a".into(), "A".into()), ("b".into(), "B".into())],
                    initial: "zz".into(),
                },
                Choice {
                    id: "k".into(),
                    label: "K".into(),
                    options: vec![],
                    initial: String::new(),
                },
            ],
            filters: vec![images()],
            ..ChooserOptions::default()
        };
        let r = request(ChooserKind::Open, o.clone());

        let ok = validate(
            &r,
            Picked::uris(["file:///tmp/a%20b"])
                .with_choice("c", "b")
                .with_choice("k", "maybe")
                .with_choice("unknown", "x")
                .with_current_filter(images()),
        )
        .unwrap();
        assert_eq!(ok.uris, vec!["file:///tmp/a%20b"]);
        assert_eq!(
            ok.choices,
            vec![("c".into(), "b".into()), ("k".into(), "false".into())]
        );
        assert_eq!(ok.current_filter, Some(images()));

        let other = FileFilter {
            name: "Other".into(),
            patterns: vec![],
        };
        let ok = validate(&r, Picked::uris(["file:///x"]).with_current_filter(other)).unwrap();
        assert_eq!(ok.current_filter, None);
        assert_eq!(ok.choices[0], ("c".into(), "a".into()));

        assert!(validate(&r, Picked::uris(["file:///a", "file:///b"])).is_err());
        assert!(validate(&r, Picked::uris(Vec::<String>::new())).is_err());
        assert!(validate(&r, Picked::uris(["https://example.com/x"])).is_err());
        assert!(validate(&r, Picked::uris(["file://host/x"])).is_err());
        assert!(validate(&r, Picked::uris(["file:///a/../etc"])).is_err());
        assert!(validate(&r, Picked::uris(["file:///a/%2E%2E/etc"])).is_err());
        // Canonical re-encoding.
        let ok = validate(&r, Picked::uris(["file://localhost/a//./b"])).unwrap();
        assert_eq!(ok.uris, vec!["file:///a/b"]);

        let mut multi = o;
        multi.multiple = true;
        let r = request(ChooserKind::Open, multi);
        assert_eq!(
            validate(&r, Picked::uris(["file:///a", "file:///b"]))
                .unwrap()
                .uris
                .len(),
            2
        );
    }

    #[test]
    fn save_files_validation() {
        let mut o = ChooserOptions {
            files: vec!["a.txt".into(), "b.txt".into()],
            ..ChooserOptions::default()
        };
        let uris = o.save_files_uris(Path::new("/tmp/out")).unwrap();
        assert_eq!(uris, vec!["file:///tmp/out/a.txt", "file:///tmp/out/b.txt"]);
        let r = request(ChooserKind::SaveFiles, o.clone());
        assert!(validate(&r, Picked::uris(uris)).is_ok());
        assert!(validate(&r, Picked::uris(["file:///tmp/out/a.txt"])).is_err());
        assert!(validate(&r, Picked::uris(["file:///tmp/a.txt", "file:///x/b.txt"])).is_err());

        o.files = vec!["../evil".into()];
        assert!(o.save_files_uris(Path::new("/tmp")).is_err());
        o.files = vec!["a/b".into()];
        assert!(o.save_files_uris(Path::new("/tmp")).is_err());
    }

    #[test]
    fn reply_drop_means_failure() {
        let (tx, rx) = async_channel::bounded(1);
        let reply = ChooserReply::new(RequestId("/r".into()), tx);
        assert!(!reply.is_closed());
        drop(reply);
        assert!(matches!(rx.try_recv(), Ok(Outcome::Failed)));

        let (tx, rx) = async_channel::bounded(1);
        ChooserReply::new(RequestId("/r".into()), tx).cancelled();
        assert!(matches!(rx.try_recv(), Ok(Outcome::Cancelled)));
        assert!(rx.try_recv().is_err());
    }
}
