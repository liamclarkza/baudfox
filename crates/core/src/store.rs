//! What is remembered between runs: devices, profiles, Bluetooth LE devices, preferences and the window's layout,
//! in one JSON file.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use directories::{ProjectDirs, UserDirs};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use uuid::Uuid;

use crate::logger::{self, DEFAULT_FILE_NAME, LogFormat};
use crate::ports::{BleProfile, Port, PortKind};
use crate::rx::local;
use crate::settings::{Choice, DeviceRecord, Profile, SessionSettings};

// MARK: Preferences

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

impl Choice for Appearance {
    const ALL: &'static [Self] = &[Self::System, Self::Light, Self::Dark];

    fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CursorShape {
    #[default]
    Block,
    Underline,
    Bar,
}

impl Choice for CursorShape {
    const ALL: &'static [Self] = &[Self::Block, Self::Underline, Self::Bar];

    fn label(self) -> &'static str {
        match self {
            Self::Block => "Block",
            Self::Underline => "Underline",
            Self::Bar => "Bar",
        }
    }
}

/// What applies to every device. Values out of range are brought into it when stored.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Preferences {
    pub appearance: Appearance,
    /// The terminal's font family. `None` is the fixed-width font that comes with the platform.
    pub font_name: Option<String>,
    /// In points.
    pub font_size: f32,
    pub cursor: CursorShape,
    pub cursor_blink: bool,
    pub bell_sound: bool,
    /// Lines kept above the screen.
    pub scrollback: u32,

    /// Leave ports that belong to the system out of the list.
    pub hide_system_ports: bool,
    /// Connect again when a device that went away returns.
    pub auto_reconnect: bool,
    /// Keep the computer awake while a session is connected.
    pub prevent_sleep: bool,
    pub break_duration_ms: u32,
    /// How long a DTR or RTS pulse lasts.
    pub pulse_duration_ms: u32,
    /// Receive when the device starts sending files with ZMODEM.
    pub auto_zmodem: bool,
    /// Where received files go. `None` is the platform's Downloads folder; see `receive_folder_or_default`.
    #[serde(skip_serializing_if = "cannot_be_stored")]
    pub receive_folder: Option<PathBuf>,

    /// Start a log whenever a device connects.
    pub auto_log: bool,
    /// Where logs go. `None` is "Baudfox Logs" in the platform's Documents folder; see `log_folder_or_default`.
    #[serde(skip_serializing_if = "cannot_be_stored")]
    pub log_folder: Option<PathBuf>,
    /// Template for `logger::file_name`.
    pub log_file_name: String,
    pub log_format: LogFormat,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            appearance: Appearance::default(),
            font_name: None,
            font_size: 13.0,
            cursor: CursorShape::default(),
            cursor_blink: true,
            bell_sound: true,
            scrollback: 10_000,
            hide_system_ports: true,
            auto_reconnect: true,
            prevent_sleep: false,
            break_duration_ms: 250,
            pulse_duration_ms: 100,
            auto_zmodem: true,
            receive_folder: None,
            auto_log: false,
            log_folder: None,
            log_file_name: DEFAULT_FILE_NAME.into(),
            log_format: LogFormat::default(),
        }
    }
}

impl Preferences {
    pub const FONT_SIZES: std::ops::RangeInclusive<f32> = 8.0..=32.0;
    pub const SCROLLBACK: std::ops::RangeInclusive<u32> = 1_000..=500_000;
    /// For breaks and for DTR and RTS pulses.
    pub const DURATIONS_MS: std::ops::RangeInclusive<u32> = 10..=5_000;

    pub fn receive_folder_or_default(&self) -> PathBuf {
        self.receive_folder.clone().unwrap_or_else(|| user_folder(UserDirs::download_dir, "Downloads"))
    }

    pub fn log_folder_or_default(&self) -> PathBuf {
        let documents = || user_folder(UserDirs::document_dir, "Documents").join("Baudfox Logs");
        self.log_folder.clone().unwrap_or_else(documents)
    }

    fn brought_into_range(mut self) -> Self {
        let into = |value: u32, range: std::ops::RangeInclusive<u32>| value.clamp(*range.start(), *range.end());
        self.font_size = match self.font_size {
            size if size.is_nan() => Self::default().font_size,
            size => size.clamp(*Self::FONT_SIZES.start(), *Self::FONT_SIZES.end()),
        };
        self.scrollback = into(self.scrollback, Self::SCROLLBACK);
        self.break_duration_ms = into(self.break_duration_ms, Self::DURATIONS_MS);
        self.pulse_duration_ms = into(self.pulse_duration_ms, Self::DURATIONS_MS);
        self
    }
}

/// A folder of the user's. Linux systems without a desktop do not say where it is, so then it is `name` in the
/// home folder.
fn user_folder(find: fn(&UserDirs) -> Option<&Path>, name: &str) -> PathBuf {
    let Some(dirs) = UserDirs::new() else { return std::env::temp_dir() };
    find(&dirs).map_or_else(|| dirs.home_dir().join(name), Path::to_owned)
}

/// JSON holds only Unicode text, and one path that is not must not keep everything else from being saved.
fn cannot_be_stored(path: &Option<PathBuf>) -> bool {
    path.as_ref().is_none_or(|p| p.to_str().is_none())
}

/// How the window was last arranged. The store keeps these as they are; the window decides what fits.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Layout {
    pub window: Option<WindowBounds>,
    pub sidebar_width: f32,
    pub sidebar_hidden: bool,
    pub hex_pane_width: f32,
    /// The send bar was last used for hex.
    pub send_bar_hex: bool,
}

impl Default for Layout {
    fn default() -> Self {
        Self { window: None, sidebar_width: 264.0, sidebar_hidden: false, hex_pane_width: 440.0, send_bar_hex: false }
    }
}

/// Where a window is when it is not maximised, in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowBounds {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub maximized: bool,
    /// The display it is on, as the platform identifies it.
    #[serde(default)]
    pub display: Option<Uuid>,
}

// MARK: Devices

/// A Bluetooth LE device that was connected to before, listed even when it is not in range.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RememberedBleDevice {
    /// As in `PortKind::BluetoothLe`.
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// The UART service to use; `None` to look for one.
    #[serde(default)]
    pub profile: Option<BleProfile>,
}

impl RememberedBleDevice {
    pub fn port(&self) -> Port {
        let Self { id, name, profile } = self.clone();
        Port { path: format!("ble:{id}"), kind: PortKind::BluetoothLe { id, name, profile } }
    }
}

// MARK: Problems

/// Why the settings file could not be used. The text is for showing to the user.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LoadProblem {
    #[error(
        "{} could not be read ({reason}). It was kept as {} and Baudfox started with default settings.",
        path.display(), name_of(kept_as)
    )]
    MovedAside { path: PathBuf, kept_as: PathBuf, reason: String },
    /// The file may be good, so it was left where it is.
    #[error("{} could not be read ({reason}). Settings changes will not be saved.", path.display())]
    Unreadable { path: PathBuf, reason: String },
    #[error(
        "{} was written by a newer version of Baudfox (format {version}). Settings changed in this version will not be saved.",
        path.display()
    )]
    NewerVersion { path: PathBuf, version: u64 },
    #[error("There is no folder for settings. Settings changes will not be saved.")]
    NoFolder,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("Settings could not be saved to {}: {reason}", path.display())]
pub struct SaveError {
    pub path: PathBuf,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProfileError {
    #[error("There is already a profile named \u{201C}{0}\u{201D}.")]
    NameTaken(String),
    #[error("A profile needs a name.")]
    NoName,
    #[error("This profile no longer exists.")]
    NotFound,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ImportError {
    #[error("This is not a file of Baudfox profiles.")]
    NotProfiles,
    #[error("These profiles were exported by a newer version of Baudfox (format {0}).")]
    NewerVersion(u64),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub added: usize,
    /// Profiles that were there under the same name and now have the imported settings.
    pub replaced: usize,
}

fn name_of(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

// MARK: File

const SCHEMA_VERSION: u64 = 1;

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct State {
    devices: BTreeMap<String, DeviceRecord>,
    profiles: Vec<Profile>,
    default_profile: Option<Uuid>,
    ble_devices: Vec<RememberedBleDevice>,
    preferences: Preferences,
    layout: Layout,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SavedState<'a> {
    schema_version: u64,
    #[serde(flatten)]
    state: &'a State,
}

impl State {
    /// Takes what can be understood, entry by entry, and leaves the rest at its default.
    fn read(file: &Value) -> Self {
        let mut profiles: Vec<Profile> = items(&file["profiles"]).filter_map(read_profile).collect();
        let mut seen = Vec::new();
        for profile in &mut profiles {
            if seen.contains(&profile.id) {
                profile.id = Uuid::new_v4();
            }
            seen.push(profile.id);
        }
        sort_profiles(&mut profiles);
        let default_profile = read::<Uuid>(&file["defaultProfile"]).filter(|id| seen.contains(id));
        let devices = file["devices"].as_object().into_iter().flatten();
        Self {
            devices: devices.filter_map(|(identity, device)| Some((identity.clone(), read(device)?))).collect(),
            profiles,
            default_profile,
            ble_devices: items(&file["bleDevices"]).filter_map(read_ble_device).collect(),
            preferences: read_fields::<Preferences>(&file["preferences"]).brought_into_range(),
            layout: read_fields(&file["layout"]),
        }
    }

    /// Settings for a device that nothing is remembered about.
    fn initial_settings(&self) -> SessionSettings {
        let default = self.profiles.iter().find(|p| Some(p.id) == self.default_profile);
        default.map(|p| p.settings.clone()).unwrap_or_default()
    }

    /// Gives the settings to the profile of that name, adding one if there is none.
    fn put_profile(&mut self, name: &str, settings: SessionSettings) -> Profile {
        if let Some(profile) = self.profiles.iter_mut().find(|p| p.name == name) {
            profile.settings = settings;
            return profile.clone();
        }
        let profile = Profile { id: Uuid::new_v4(), name: name.to_owned(), settings };
        self.profiles.push(profile.clone());
        sort_profiles(&mut self.profiles);
        profile
    }
}

fn items(list: &Value) -> impl Iterator<Item = &Value> {
    list.as_array().into_iter().flatten()
}

fn read<T: DeserializeOwned>(value: &Value) -> Option<T> {
    T::deserialize(value).ok()
}

/// Reads an object field by field, so that one bad value costs only itself.
fn read_fields<T: Serialize + DeserializeOwned + Default>(value: &Value) -> T {
    let mut read_so_far = T::default();
    let Ok(Value::Object(mut fields)) = serde_json::to_value(&read_so_far) else { return read_so_far };
    for (key, value) in value.as_object().into_iter().flatten() {
        let previous = fields.insert(key.clone(), value.clone());
        match T::deserialize(&Value::Object(fields.clone())) {
            Ok(with_field) => read_so_far = with_field,
            Err(_) => {
                match previous {
                    Some(previous) => fields.insert(key.clone(), previous),
                    None => fields.remove(key),
                };
            }
        }
    }
    read_so_far
}

fn read_profile(value: &Value) -> Option<Profile> {
    value.is_object().then(|| Profile {
        id: read(&value["id"]).unwrap_or_else(Uuid::new_v4),
        name: profile_name(value["name"].as_str().unwrap_or_default()).to_owned(),
        settings: read(&value["settings"]).unwrap_or_default(),
    })
}

fn profile_name(name: &str) -> &str {
    if name.trim().is_empty() { "Profile" } else { name.trim() }
}

fn read_ble_device(value: &Value) -> Option<RememberedBleDevice> {
    let id = value["id"].as_str().filter(|id| !id.is_empty())?;
    let name = value["name"].as_str().unwrap_or_default();
    Some(RememberedBleDevice { id: id.to_owned(), name: name.to_owned(), profile: read(&value["profile"]) })
}

fn sort_profiles(profiles: &mut [Profile]) {
    profiles.sort_by(|a, b| compare_names(&a.name, &b.name));
}

/// Orders names as a person would: without regard to case, and "Board 2" before "Board 10".
fn compare_names(a: &str, b: &str) -> Ordering {
    fn key(name: &str) -> Vec<(u128, String)> {
        // Each item is a number and the text after it, so the text before the first number has number 0.
        let mut parts = vec![(0, String::new())];
        let mut number = String::new();
        for c in name.chars().flat_map(char::to_lowercase) {
            if c.is_ascii_digit() {
                number.push(c);
                continue;
            }
            if !number.is_empty() {
                parts.push((std::mem::take(&mut number).parse().unwrap_or(u128::MAX), String::new()));
            }
            if let Some((_, text)) = parts.last_mut() {
                text.push(c);
            }
        }
        if !number.is_empty() {
            parts.push((number.parse().unwrap_or(u128::MAX), String::new()));
        }
        parts
    }
    key(a).cmp(&key(b)).then_with(|| a.cmp(b))
}

/// Reads the file. Also says whether it may be written over.
fn load(path: &Path) -> (State, bool, Option<LoadProblem>) {
    let path_owned = || path.to_owned();
    let bytes = match retrying(|| fs::read(path)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return (State::default(), true, None),
        // Says nothing about what is in the file, so it stays where it is.
        Err(error) => {
            let problem = LoadProblem::Unreadable { path: path_owned(), reason: error.to_string() };
            return (State::default(), false, Some(problem));
        }
    };
    let reason = match parse(&bytes) {
        Ok((file, version)) if version > SCHEMA_VERSION => {
            return (State::read(&file), false, Some(LoadProblem::NewerVersion { path: path_owned(), version }));
        }
        Ok((file, _)) => return (State::read(&file), true, None),
        Err(reason) => reason,
    };
    match move_aside(path) {
        Ok(kept_as) => (State::default(), true, Some(LoadProblem::MovedAside { path: path_owned(), kept_as, reason })),
        Err(_) => (State::default(), false, Some(LoadProblem::Unreadable { path: path_owned(), reason })),
    }
}

fn parse(bytes: &[u8]) -> Result<(Value, u64), String> {
    let file: Value = serde_json::from_slice(without_bom(bytes)).map_err(|error| error.to_string())?;
    if !file.is_object() {
        return Err("it does not hold settings".into());
    }
    let version = match &file["schemaVersion"] {
        Value::Null => SCHEMA_VERSION,
        version => version.as_u64().ok_or("its format version is not a number")?,
    };
    Ok((file, version))
}

/// Windows editors put a byte order mark at the start of a file.
fn without_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes)
}

/// Renames settings.json to settings.unreadable-20261110-221008.json, or to a similar name that is free.
fn move_aside(path: &Path) -> io::Result<PathBuf> {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let time = local(SystemTime::now()).strftime("%Y%m%d-%H%M%S").to_string();
    let names = std::iter::once(String::new()).chain((2..).map(|n| format!("-{n}")));
    let mut candidates = names.map(|n| path.with_file_name(format!("{stem}.unreadable-{time}{n}.json")));
    let free = candidates.find(|p| !p.exists()).ok_or(io::ErrorKind::AlreadyExists)?;
    fs::rename(path, &free)?;
    Ok(free)
}

/// Replaces the file in one step, so that a crash or a full disk leaves either the old settings or the new ones.
fn write(path: &Path, state: &State) -> io::Result<()> {
    let mut json = serde_json::to_vec_pretty(&SavedState { schema_version: SCHEMA_VERSION, state })?;
    json.push(b'\n');
    // A link is followed, so that settings kept elsewhere stay linked.
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    if let Some(folder) = target.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut name = target.file_name().unwrap_or_default().to_owned();
    name.push(format!(".{}.new", std::process::id()));
    let new = target.with_file_name(name);
    let written = write_new(&new, &json).and_then(|()| retrying(|| fs::rename(&new, &target)));
    if written.is_err() {
        let _ = fs::remove_file(&new);
    }
    written
}

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::File::create(path)?;
    file.write_all(bytes)?;
    logger::sync(&file)
}

/// Reads or replaces the file. Windows refuses for as long as another program, such as a virus scanner or a backup,
/// has it open, so there this goes on trying for half a second.
fn retrying<T>(attempt: impl Fn() -> io::Result<T>) -> io::Result<T> {
    let attempts = if cfg!(windows) { 10 } else { 1 };
    for _ in 1..attempts {
        match attempt() {
            Err(error) if error.kind() != io::ErrorKind::NotFound => std::thread::sleep(Duration::from_millis(50)),
            done => return done,
        }
    }
    attempt()
}

// MARK: Store

type SaveErrorHandler = Arc<dyn Fn(&SaveError) + Send + Sync>;

/// Remembers settings. May be shared between threads.
///
/// Reading and changing work on a copy in memory and never wait for the disk. Changes are saved by a thread of the
/// store's own within about half a second, many at a time when they come quickly. Call `flush` before ending the
/// process. Dropping the store does the same.
pub struct SettingsStore {
    shared: Arc<Shared>,
    saver: Option<JoinHandle<()>>,
    load_problem: Option<LoadProblem>,
}

struct Shared {
    /// `None` when changes are kept in memory only.
    path: Option<PathBuf>,
    inner: Mutex<Inner>,
    /// A change was made, someone waits for a save, or the store is closing.
    changed: Condvar,
    /// A save has ended, well or not.
    saved: Condvar,
    on_error: Mutex<Option<SaveErrorHandler>>,
}

struct Inner {
    state: State,
    /// Counts changes.
    revision: u64,
    /// The revision that was last saved, or tried to be.
    saved_revision: u64,
    /// The revision that `flush` waits for, or last waited for. It is saved without delay.
    wanted_revision: u64,
    save_error: Option<SaveError>,
    closing: bool,
}

impl SettingsStore {
    const FLUSH_LIMIT: Duration = Duration::from_secs(10);
    /// How long changes are gathered before they are saved. Dragging a divider makes a hundred in a second, and each
    /// save waits for the disk.
    const SAVE_DELAY: Duration = Duration::from_millis(400);

    /// Opens the settings of the user. Blocks while the file is read.
    pub fn open_default() -> Self {
        match Self::default_path() {
            Some(path) => Self::open(path),
            None => Self::new(None, State::default(), Some(LoadProblem::NoFolder)),
        }
    }

    /// Opens a settings file, which need not exist. Blocks while it is read. Always gives a working store; when the
    /// file could not be used, `load_problem` says so.
    pub fn open(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let (state, writable, problem) = load(&path);
        Self::new(writable.then_some(path), state, problem)
    }

    /// `settings.json` in `~/Library/Application Support/dev.baudfox.Baudfox` on macOS,
    /// `%APPDATA%\baudfox\Baudfox\config` on Windows, and `~/.config/baudfox` (or under `$XDG_CONFIG_HOME`) on Linux.
    pub fn default_path() -> Option<PathBuf> {
        Some(ProjectDirs::from("dev", "baudfox", "Baudfox")?.config_dir().join("settings.json"))
    }

    fn new(path: Option<PathBuf>, state: State, load_problem: Option<LoadProblem>) -> Self {
        let inner =
            Inner { state, revision: 0, saved_revision: 0, wanted_revision: 0, save_error: None, closing: false };
        let shared = Arc::new(Shared {
            path,
            inner: Mutex::new(inner),
            changed: Condvar::new(),
            saved: Condvar::new(),
            on_error: Mutex::new(None),
        });
        let saver = shared.path.is_some().then(|| {
            let shared = shared.clone();
            std::thread::Builder::new().name("settings".into()).spawn(move || shared.save_changes())
        });
        // Without a thread the changes are saved by `flush`.
        Self { shared, saver: saver.and_then(Result::ok), load_problem }
    }

    /// What was wrong with the settings file when it was opened. Show it once.
    pub fn load_problem(&self) -> Option<&LoadProblem> {
        self.load_problem.as_ref()
    }

    /// Whether changes last only until the store is dropped, for the reason in `load_problem`.
    pub fn is_read_only(&self) -> bool {
        self.shared.path.is_none()
    }

    /// Calls `handler` when saving stops working: once, and again only after a save has worked in between.
    /// It is called from the store's thread, or from the one that calls `flush`.
    pub fn on_save_error(&self, handler: impl Fn(&SaveError) + Send + Sync + 'static) {
        *lock(&self.shared.on_error) = Some(Arc::new(handler));
    }

    /// Why the last save failed; `None` when it worked.
    pub fn save_error(&self) -> Option<SaveError> {
        self.shared.lock().save_error.clone()
    }

    /// Waits until every change made so far is saved, trying again if the last save failed. Blocks, for ten seconds
    /// at most.
    pub fn flush(&self) -> Result<(), SaveError> {
        let Some(path) = &self.shared.path else { return Ok(()) };
        let mut inner = self.shared.lock();
        if inner.save_error.is_some() {
            inner.revision += 1;
        }
        if self.saver.is_none() {
            drop(inner);
            self.shared.save(path);
            return self.save_error().map_or(Ok(()), Err);
        }
        let wanted = inner.revision;
        inner.wanted_revision = wanted;
        self.shared.changed.notify_one();
        let deadline = Instant::now() + Self::FLUSH_LIMIT;
        while inner.saved_revision < wanted {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(SaveError { path: path.clone(), reason: "the disk does not respond".into() });
            }
            inner = self.shared.saved.wait_timeout(inner, left).unwrap_or_else(PoisonError::into_inner).0;
        }
        inner.save_error.clone().map_or(Ok(()), Err)
    }

    fn get<T>(&self, read: impl FnOnce(&State) -> T) -> T {
        read(&self.shared.lock().state)
    }

    /// Edits a copy, so that an edit that panics or changes nothing leaves no trace.
    fn change<T>(&self, edit: impl FnOnce(&mut State) -> T) -> T {
        let mut inner = self.shared.lock();
        let mut state = inner.state.clone();
        let result = edit(&mut state);
        if state != inner.state {
            inner.state = state;
            inner.revision += 1;
            self.shared.changed.notify_one();
        }
        result
    }

    // MARK: Devices

    /// The settings to use for a device. One that has none of its own gets those of the default profile.
    pub fn settings(&self, identity: &str) -> SessionSettings {
        self.get(|s| s.devices.get(identity).map_or_else(|| s.initial_settings(), |d| d.settings.clone()))
    }

    /// What is remembered about a device, if anything is.
    pub fn device(&self, identity: &str) -> Option<DeviceRecord> {
        self.get(|s| s.devices.get(identity).cloned())
    }

    /// Every remembered device by its identity.
    pub fn devices(&self) -> BTreeMap<String, DeviceRecord> {
        self.get(|s| s.devices.clone())
    }

    /// Changes what is remembered about a device. A new one starts with the default profile's settings.
    /// `edit` must not call the store.
    pub fn update_device(&self, identity: &str, edit: impl FnOnce(&mut DeviceRecord)) {
        self.change(|s| {
            let settings = s.initial_settings();
            edit(s.devices.entry(identity.to_owned()).or_insert(DeviceRecord { settings, ..Default::default() }));
        });
    }

    /// Forgets a device's name and settings, and for a Bluetooth LE device the device itself.
    pub fn forget_device(&self, identity: &str) {
        self.change(|s| {
            s.devices.remove(identity);
            s.ble_devices.retain(|d| Some(d.id.as_str()) != identity.strip_prefix("ble:"));
        });
    }

    /// Remembered Bluetooth LE devices in the order they were first connected to.
    pub fn ble_devices(&self) -> Vec<RememberedBleDevice> {
        self.get(|s| s.ble_devices.clone())
    }

    /// Remembers a Bluetooth LE device, in place of what was known under the same `id`.
    pub fn remember_ble_device(&self, device: RememberedBleDevice) {
        self.change(|s| match s.ble_devices.iter_mut().find(|d| d.id == device.id) {
            Some(known) => *known = device,
            None => s.ble_devices.push(device),
        });
    }

    // MARK: Profiles

    /// All profiles, sorted by name.
    pub fn profiles(&self) -> Vec<Profile> {
        self.get(|s| s.profiles.clone())
    }

    /// Saves settings as a profile. One with the same name gets the new settings and keeps its `id`.
    pub fn save_profile(&self, name: &str, settings: SessionSettings) -> Result<Profile, ProfileError> {
        if name.trim().is_empty() {
            return Err(ProfileError::NoName);
        }
        Ok(self.change(|s| s.put_profile(name.trim(), settings)))
    }

    /// Changes the name and settings of the profile with the same `id`.
    pub fn update_profile(&self, mut profile: Profile) -> Result<(), ProfileError> {
        profile.name = profile.name.trim().to_owned();
        if profile.name.is_empty() {
            return Err(ProfileError::NoName);
        }
        self.change(|s| {
            if s.profiles.iter().any(|p| p.name == profile.name && p.id != profile.id) {
                return Err(ProfileError::NameTaken(profile.name));
            }
            let stored = s.profiles.iter_mut().find(|p| p.id == profile.id).ok_or(ProfileError::NotFound)?;
            *stored = profile;
            sort_profiles(&mut s.profiles);
            Ok(())
        })
    }

    pub fn delete_profile(&self, id: Uuid) {
        self.change(|s| {
            s.profiles.retain(|p| p.id != id);
            s.default_profile.take_if(|default| *default == id);
        });
    }

    /// Copies a profile as "Name copy", or "Name copy 2" and so on when that is taken.
    pub fn duplicate_profile(&self, id: Uuid) -> Result<Profile, ProfileError> {
        self.change(|s| {
            let original = s.profiles.iter().find(|p| p.id == id).ok_or(ProfileError::NotFound)?.clone();
            let mut name = format!("{} copy", original.name);
            let mut number = 2;
            while s.profiles.iter().any(|p| p.name == name) {
                name = format!("{} copy {number}", original.name);
                number += 1;
            }
            Ok(s.put_profile(&name, original.settings))
        })
    }

    /// The profile that devices seen for the first time start with.
    pub fn default_profile(&self) -> Option<Uuid> {
        self.get(|s| s.default_profile)
    }

    /// `None`, or the `id` of no profile, is for the built-in defaults.
    pub fn set_default_profile(&self, id: Option<Uuid>) {
        self.change(|s| s.default_profile = id.filter(|id| s.profiles.iter().any(|p| p.id == *id)));
    }

    /// Every profile as a JSON file to share.
    pub fn export_profiles(&self) -> String {
        let profiles: Vec<Value> =
            self.profiles().iter().map(|p| serde_json::json!({ "name": p.name, "settings": p.settings })).collect();
        let file = serde_json::json!({ "format": PROFILES_FORMAT, "version": PROFILES_VERSION, "profiles": profiles });
        format!("{file:#}\n")
    }

    /// Adds the profiles of an exported file. One with the name of a profile that is there replaces its settings.
    /// After an error nothing has changed.
    pub fn import_profiles(&self, file: &[u8]) -> Result<ImportReport, ImportError> {
        let incoming = read_exported(file)?;
        Ok(self.change(|s| {
            let names = |s: &State| s.profiles.iter().map(|p| p.name.clone()).collect::<Vec<_>>();
            let before = names(s);
            let mut replaced: Vec<&str> =
                incoming.iter().map(|p| p.name.as_str()).filter(|name| before.iter().any(|b| b == name)).collect();
            replaced.sort_unstable();
            replaced.dedup();
            for profile in &incoming {
                s.put_profile(&profile.name, profile.settings.clone());
            }
            ImportReport { added: names(s).len() - before.len(), replaced: replaced.len() }
        }))
    }

    // MARK: Preferences

    pub fn preferences(&self) -> Preferences {
        self.get(|s| s.preferences.clone())
    }

    /// Changes preferences. `edit` must not call the store.
    pub fn update_preferences(&self, edit: impl FnOnce(&mut Preferences)) {
        self.change(|s| {
            let mut preferences = s.preferences.clone();
            edit(&mut preferences);
            s.preferences = preferences.brought_into_range();
        });
    }

    pub fn layout(&self) -> Layout {
        self.get(|s| s.layout.clone())
    }

    /// Changes the remembered window layout. `edit` must not call the store.
    pub fn update_layout(&self, edit: impl FnOnce(&mut Layout)) {
        self.change(|s| edit(&mut s.layout));
    }
}

impl Drop for SettingsStore {
    fn drop(&mut self) {
        // Failures have been reported to the handler.
        let flushed = self.flush();
        self.shared.lock().closing = true;
        self.shared.changed.notify_one();
        // A save that hangs must not keep the app from quitting.
        if let Some(saver) = self.saver.take()
            && (flushed.is_ok() || saver.is_finished())
        {
            let _ = saver.join();
        }
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        lock(&self.inner)
    }

    /// The saving thread: saves when something has changed, until the store closes.
    fn save_changes(&self) {
        let Some(path) = &self.path else { return };
        loop {
            let mut inner = self.lock();
            while inner.revision == inner.saved_revision {
                if inner.closing {
                    return;
                }
                inner = self.changed.wait(inner).unwrap_or_else(PoisonError::into_inner);
            }
            let due = Instant::now() + SettingsStore::SAVE_DELAY;
            while !inner.closing && inner.wanted_revision <= inner.saved_revision {
                let left = due.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                inner = self.changed.wait_timeout(inner, left).unwrap_or_else(PoisonError::into_inner).0;
            }
            drop(inner);
            self.save(path);
        }
    }

    fn save(&self, path: &Path) {
        let (state, revision) = {
            let inner = self.lock();
            (inner.state.clone(), inner.revision)
        };
        let result = write(path, &state);
        let error = result.err().map(|e| SaveError { path: path.to_owned(), reason: e.to_string() });
        let newly_failed = {
            let mut inner = self.lock();
            inner.saved_revision = revision;
            let had_failed = inner.save_error.is_some();
            inner.save_error = error.clone();
            !had_failed
        };
        self.saved.notify_all();
        if let Some(error) = error.filter(|_| newly_failed) {
            log::error!("{error}");
            let handler = lock(&self.on_error).clone();
            if let Some(handler) = handler {
                handler(&error);
            }
        }
    }
}

/// A panic in someone's `edit` leaves the state as it was, so the lock stays good.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// MARK: Exported profiles

const PROFILES_FORMAT: &str = "baudfox-profiles";
const PROFILES_VERSION: u64 = 1;

/// Reads an exported file, or a bare list of profiles.
fn read_exported(file: &[u8]) -> Result<Vec<Profile>, ImportError> {
    let file: Value = serde_json::from_slice(without_bom(file)).map_err(|_| ImportError::NotProfiles)?;
    let list = if file.is_array() {
        &file
    } else {
        if file["format"] != PROFILES_FORMAT {
            return Err(ImportError::NotProfiles);
        }
        match file["version"].as_u64() {
            Some(version) if version > PROFILES_VERSION => return Err(ImportError::NewerVersion(version)),
            _ => &file["profiles"],
        }
    };
    let list = list.as_array().ok_or(ImportError::NotProfiles)?;
    let profiles: Vec<Profile> = list.iter().map(with_current_spelling).filter_map(|p| read_profile(&p)).collect();
    if profiles.is_empty() && !list.is_empty() { Err(ImportError::NotProfiles) } else { Ok(profiles) }
}

/// Bare lists give data and stop bits as numbers, and spell two keys in another way. Read as they are, those settings
/// would silently become the defaults.
fn with_current_spelling(profile: &Value) -> Value {
    let mut profile = profile.clone();
    if let Some(terminal) = profile.pointer_mut("/settings/terminal").and_then(Value::as_object_mut) {
        for (other, key) in [("lfAsCRLF", "lfAsCrlf"), ("crAsCRLF", "crAsCrlf")] {
            if let Some(value) = terminal.remove(other) {
                terminal.entry(key).or_insert(value);
            }
        }
    }
    for (key, words) in [
        ("dataBits", &[(5, "five"), (6, "six"), (7, "seven"), (8, "eight")][..]),
        ("stopBits", &[(1, "one"), (2, "two")]),
    ] {
        let Some(value) = profile.pointer_mut("/settings/line").and_then(|line| line.get_mut(key)) else { continue };
        if let Some((_, word)) = words.iter().find(|(number, _)| value.as_u64() == Some(*number)) {
            *value = Value::from(*word);
        }
    }
    profile
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{
        BackspaceKey, DataBits, Emulation, FlowControl, LineEnding, LineSettings, LineStateOnOpen, Parity, SendMode,
        StopBits, TerminalSettings, TextEncoding, TextPacing, TimestampMode,
    };
    use std::sync::atomic::{AtomicUsize, Ordering as Atomic};

    struct Fixture {
        _folder: tempfile::TempDir,
        path: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join("Baudfox").join("settings.json");
            Self { _folder: folder, path }
        }

        fn holding(text: &str) -> Self {
            let fixture = Self::new();
            fs::create_dir_all(fixture.path.parent().unwrap()).unwrap();
            fs::write(&fixture.path, text).unwrap();
            fixture
        }

        fn open(&self) -> SettingsStore {
            SettingsStore::open(&self.path)
        }

        fn files(&self) -> Vec<String> {
            let entries = fs::read_dir(self.path.parent().unwrap()).unwrap();
            let mut names: Vec<_> = entries.map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
            names.sort();
            names
        }

        fn json(&self) -> Value {
            serde_json::from_slice(&fs::read(&self.path).unwrap()).unwrap()
        }
    }

    fn rate(baud_rate: u32) -> SessionSettings {
        let mut settings = SessionSettings::default();
        settings.line.baud_rate = baud_rate;
        settings
    }

    fn names(store: &SettingsStore) -> Vec<String> {
        store.profiles().into_iter().map(|p| p.name).collect()
    }

    // MARK: Saving and loading

    #[test]
    fn everything_is_there_after_opening_again() {
        let f = Fixture::new();
        let store = f.open();
        assert_eq!(store.load_problem(), None);
        store.update_device("usb:1", |d| {
            d.friendly_name = Some("nRF".into());
            d.settings = rate(1_000_000);
            d.auto_connect = true;
        });
        let profile = store.save_profile("Cisco", rate(9600)).unwrap();
        store.set_default_profile(Some(profile.id));
        let ble = RememberedBleDevice {
            id: "AA:BB".into(),
            name: "Thingy".into(),
            profile: Some(BleProfile {
                name: "Nordic UART".into(),
                service: Uuid::new_v4(),
                write: Uuid::new_v4(),
                notify: Uuid::new_v4(),
            }),
        };
        store.remember_ble_device(ble.clone());
        store.update_preferences(|p| {
            p.font_name = Some("Menlo".into());
            p.font_size = 13.5;
            p.log_folder = Some("/tmp/日本".into());
        });
        store.update_layout(|l| {
            l.window = Some(WindowBounds {
                x: -10.0,
                y: 5.5,
                width: 900.0,
                height: 600.0,
                maximized: true,
                display: Some(Uuid::nil()),
            });
        });
        let state = store.get(State::clone);
        drop(store);

        let again = f.open();
        assert_eq!(again.load_problem(), None);
        assert_eq!(again.get(State::clone), state);
        assert_eq!(again.ble_devices(), [ble]);
        assert_eq!(f.files(), ["settings.json"], "no temporary file is left");
        assert_eq!(f.json()["schemaVersion"], SCHEMA_VERSION);
    }

    #[test]
    fn saving_replaces_the_file_that_is_there() {
        let f = Fixture::new();
        let store = f.open();
        for rate in [1, 2, 3] {
            store.update_device("d", |d| d.settings.line.baud_rate = rate);
            store.flush().unwrap();
            assert_eq!(f.json()["devices"]["d"]["settings"]["line"]["baudRate"], rate);
        }
    }

    #[test]
    fn nothing_is_written_until_something_changes() {
        let f = Fixture::new();
        let store = f.open();
        store.update_preferences(|_| {});
        store.flush().unwrap();
        assert!(!f.path.exists());
    }

    #[test]
    fn quick_changes_are_saved_together_and_without_being_asked() {
        let f = Fixture::new();
        let store = f.open();
        let width_in_file = || {
            let file: Value = serde_json::from_slice(&fs::read(&f.path).ok()?).ok()?;
            file["layout"]["sidebarWidth"].as_f64().map(|width| width as u32)
        };
        let started = Instant::now();
        let mut seen = std::collections::BTreeSet::new();
        for width in 1..=100 {
            store.update_layout(|l| l.sidebar_width = width as f32);
            std::thread::sleep(Duration::from_millis(10));
            seen.extend(width_in_file());
        }
        let most = started.elapsed().as_millis() / SettingsStore::SAVE_DELAY.as_millis() + 1;
        assert!(seen.len() as u128 <= most, "{} saves in {:?}", seen.len(), started.elapsed());

        let deadline = Instant::now() + Duration::from_secs(20);
        while width_in_file() != Some(100) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(width_in_file(), Some(100));
    }

    #[test]
    fn flushing_does_not_wait_for_more_changes() {
        let f = Fixture::new();
        let store = f.open();
        let fastest = (1..=10).map(|rate| {
            let started = Instant::now();
            store.update_device("d", |d| d.settings.line.baud_rate = rate);
            store.flush().unwrap();
            started.elapsed()
        });
        assert!(fastest.min().unwrap() < SettingsStore::SAVE_DELAY);
    }

    #[test]
    fn changes_from_many_threads_all_reach_the_file() {
        let f = Fixture::new();
        let store = f.open();
        std::thread::scope(|scope| {
            for i in 0..40 {
                let store = &store;
                scope.spawn(move || {
                    store.update_device(&format!("dev{i}"), |d| d.friendly_name = Some(format!("n{i}")))
                });
            }
        });
        store.flush().unwrap();
        assert_eq!(store.devices().len(), 40);
        assert_eq!(f.open().devices(), store.devices());
    }

    #[test]
    fn a_damaged_file_is_kept_and_reported() {
        let garbage = r#"{"devices": {"dev1": {"settings": "#;
        let f = Fixture::holding(garbage);
        let store = f.open();
        assert!(!store.is_read_only());
        let Some(LoadProblem::MovedAside { kept_as, .. }) = store.load_problem() else { panic!() };
        assert!(store.load_problem().unwrap().to_string().contains(&name_of(kept_as)));
        assert_eq!(fs::read_to_string(kept_as).unwrap(), garbage);

        store.save_profile("New", rate(1)).unwrap();
        store.flush().unwrap();
        assert_eq!(names(&f.open()), ["New"]);

        // A second one, perhaps within the same second, does not take the place of the first.
        fs::write(&f.path, "[]").unwrap();
        assert!(matches!(f.open().load_problem(), Some(LoadProblem::MovedAside { .. })));
        assert_eq!(f.files().len(), 2);
        assert_eq!(fs::read_to_string(kept_as).unwrap(), garbage);
    }

    #[test]
    fn a_file_that_cannot_be_read_is_left_alone() {
        // Reading a folder fails on every platform, and for every user.
        let f = Fixture::new();
        fs::create_dir_all(&f.path).unwrap();
        let store = f.open();
        assert!(store.is_read_only());
        assert!(matches!(store.load_problem(), Some(LoadProblem::Unreadable { .. })), "{:?}", store.load_problem());
        store.save_profile("A", rate(1)).unwrap();
        drop(store);
        assert_eq!(f.files(), ["settings.json"]);
        assert!(f.path.is_dir());
    }

    #[cfg(windows)]
    #[test]
    fn a_file_another_program_has_open_for_a_moment_is_read() {
        use std::os::windows::fs::OpenOptionsExt;
        let f = Fixture::holding(r#"{"profiles": [{"name": "Kept"}]}"#);
        let held = fs::OpenOptions::new().read(true).share_mode(0).open(&f.path).unwrap();
        assert!(fs::read(&f.path).is_err());
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(held);
        });
        let store = f.open();
        release.join().unwrap();
        assert_eq!(store.load_problem(), None);
        assert_eq!(names(&store), ["Kept"]);
    }

    #[test]
    fn a_file_from_a_newer_version_is_read_but_never_written() {
        let json = r#"{"schemaVersion": 99, "future": [1], "profiles": [{"name": "Kept", "settings": {"line": {"parity": "mark"}}}]}"#;
        let f = Fixture::holding(json);
        let store = f.open();
        assert!(store.is_read_only());
        assert!(matches!(store.load_problem(), Some(LoadProblem::NewerVersion { version: 99, .. })));
        store.save_profile("Not saved", rate(1)).unwrap();
        assert_eq!(names(&store), ["Kept", "Not saved"]);
        store.flush().unwrap();
        drop(store);
        assert_eq!(fs::read_to_string(&f.path).unwrap(), json);
    }

    #[test]
    fn a_save_error_is_reported_once_until_saving_works_again() {
        let f = Fixture::new();
        let store = f.open();
        // A file where the folder should be.
        let folder = f.path.parent().unwrap();
        fs::write(folder, "in the way").unwrap();
        let reports = Arc::new(AtomicUsize::new(0));
        let count = reports.clone();
        store.on_save_error(move |_| {
            count.fetch_add(1, Atomic::SeqCst);
        });
        store.save_profile("A", rate(1)).unwrap();
        assert!(store.flush().is_err());
        store.save_profile("B", rate(1)).unwrap();
        let error = store.flush().unwrap_err();
        assert!(error.to_string().contains("settings.json"), "{error}");
        assert_eq!(store.save_error(), Some(error));

        fs::remove_file(folder).unwrap();
        store.flush().unwrap();
        assert_eq!(store.save_error(), None);
        assert_eq!(names(&f.open()), ["A", "B"]);
        drop(store);
        assert_eq!(reports.load(Atomic::SeqCst), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_settings_file_stays_a_link() {
        let f = Fixture::holding("");
        let real = f.path.with_file_name("elsewhere.json");
        fs::write(&real, "{}").unwrap();
        fs::remove_file(&f.path).unwrap();
        std::os::unix::fs::symlink(&real, &f.path).unwrap();
        let store = f.open();
        store.save_profile("A", rate(1)).unwrap();
        store.flush().unwrap();
        assert!(f.path.is_symlink());
        assert!(fs::read_to_string(&real).unwrap().contains("\"A\""));
    }

    #[test]
    fn the_settings_file_has_a_place_on_this_platform() {
        let path = SettingsStore::default_path().unwrap();
        assert!(path.is_absolute() && path.ends_with("settings.json"));
    }

    // MARK: Lenient reading

    #[test]
    fn a_damaged_entry_costs_only_itself() {
        let f = Fixture::holding(
            "\u{FEFF}{
                \"devices\": { \"usb:1\": {}, \"usb:2\": { \"friendlyName\": \"nRF\", \"autoConnect\": true, \"x\": 1 }, \"usb:3\": 7 },
                \"profiles\": [{}, 5, { \"name\": \"Named\", \"id\": \"not-a-uuid\", \"settings\": [] }],
                \"defaultProfile\": \"2F0A6E1C-7C0B-4E0B-9B60-0D3E6C1A2B3C\",
                \"bleDevices\": [{ \"id\": \"a\", \"profile\": \"?\" }, { \"name\": \"no id\" }],
                \"preferences\": { \"fontSize\": \"big\", \"scrollback\": -1, \"cursor\": \"bar\", \"breakDurationMs\": 99999,
                                   \"bellSound\": null, \"logFileName\": \"x\", \"logFormat\": \"html\", \"added\": {} },
                \"layout\": { \"sidebarWidth\": 300, \"window\": { \"x\": 1 } }
            }",
        );
        let store = f.open();
        assert_eq!(store.load_problem(), None);
        assert_eq!(store.device("usb:1"), Some(DeviceRecord::default()));
        let two = store.device("usb:2").unwrap();
        assert_eq!((two.friendly_name.as_deref(), two.auto_connect), (Some("nRF"), true));
        assert_eq!(store.device("usb:3"), None);
        assert_eq!(names(&store), ["Named", "Profile"]);
        assert_eq!(store.default_profile(), None);
        assert_eq!(store.ble_devices(), [RememberedBleDevice { id: "a".into(), name: String::new(), profile: None }]);
        let expected = Preferences {
            cursor: CursorShape::Bar,
            break_duration_ms: 5_000,
            log_file_name: "x".into(),
            ..Default::default()
        };
        assert_eq!(store.preferences(), expected);
        assert_eq!(store.layout(), Layout { sidebar_width: 300.0, ..Default::default() });
    }

    #[test]
    fn preferences_out_of_range_are_brought_into_it() {
        let store = Fixture::new().open();
        store.update_preferences(|p| {
            p.font_size = f32::NAN;
            p.scrollback = 0;
            p.pulse_duration_ms = 1;
        });
        let p = store.preferences();
        assert_eq!((p.font_size, p.scrollback, p.pulse_duration_ms), (13.0, 1_000, 10));
        store.update_preferences(|p| p.font_size = 200.0);
        assert_eq!(store.preferences().font_size, 32.0);
    }

    #[test]
    fn folders_default_to_the_users_own() {
        let mut p = Preferences::default();
        assert!(p.log_folder_or_default().ends_with("Baudfox Logs"));
        assert!(p.receive_folder_or_default().is_absolute());
        p.log_folder = Some("/elsewhere".into());
        assert_eq!(p.log_folder_or_default(), Path::new("/elsewhere"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_path_that_is_not_unicode_does_not_stop_the_rest_from_being_saved() {
        use std::os::unix::ffi::OsStringExt;
        let f = Fixture::new();
        let store = f.open();
        store.update_preferences(|p| {
            p.log_folder = Some(std::ffi::OsString::from_vec(b"/tmp/\xff".into()).into());
            p.auto_log = true;
        });
        store.flush().unwrap();
        assert_eq!(f.open().preferences(), Preferences { auto_log: true, ..Default::default() });
    }

    // MARK: Devices

    #[test]
    fn a_new_device_starts_with_the_default_profile() {
        let store = Fixture::new().open();
        assert_eq!(store.settings("new"), SessionSettings::default());
        let profile = store.save_profile("Cisco", rate(9600)).unwrap();
        store.set_default_profile(Some(profile.id));
        assert_eq!(store.settings("new").line.baud_rate, 9600);
        assert_eq!(store.device("new"), None);
        store.update_device("new", |d| d.friendly_name = Some("Router".into()));
        store.delete_profile(profile.id);
        assert_eq!(store.default_profile(), None);
        assert_eq!(store.settings("new").line.baud_rate, 9600, "the device has its own copy");
    }

    #[test]
    fn forgetting_a_bluetooth_device_takes_it_off_the_list() {
        let store = Fixture::new().open();
        let device = |id: &str, name: &str| RememberedBleDevice { id: id.into(), name: name.into(), profile: None };
        store.remember_ble_device(device("a", "First"));
        store.remember_ble_device(device("b", "Second"));
        store.remember_ble_device(device("a", "Renamed"));
        assert_eq!(store.ble_devices(), [device("a", "Renamed"), device("b", "Second")]);
        store.update_device("ble:a", |d| d.auto_connect = true);
        store.forget_device("ble:a");
        store.forget_device("b");
        assert_eq!(store.ble_devices(), [device("b", "Second")]);
        assert_eq!(store.device("ble:a"), None);
        assert_eq!(device("b", "Second").port().path, "ble:b");
    }

    // MARK: Profiles

    #[test]
    fn saving_under_a_taken_name_replaces_the_settings() {
        let store = Fixture::new().open();
        let first = store.save_profile("Board", rate(1)).unwrap();
        let second = store.save_profile(" Board ", rate(2)).unwrap();
        assert_eq!(first.id, second.id);
        assert_eq!(store.profiles(), [second]);
        assert_eq!(store.save_profile(" ", rate(1)), Err(ProfileError::NoName));
    }

    #[test]
    fn renaming_keeps_names_unique_and_sorted() {
        let store = Fixture::new().open();
        let mut profiles = ["board 10", "Board 2", "Alpha"].map(|n| store.save_profile(n, rate(1)).unwrap());
        assert_eq!(names(&store), ["Alpha", "Board 2", "board 10"]);
        profiles[2].name = "Zulu".into();
        store.update_profile(profiles[2].clone()).unwrap();
        assert_eq!(names(&store), ["Board 2", "board 10", "Zulu"]);
        profiles[2].name = "Board 2".into();
        assert_eq!(store.update_profile(profiles[2].clone()), Err(ProfileError::NameTaken("Board 2".into())));
        store.delete_profile(profiles[2].id);
        profiles[2].name = "Back".into();
        assert_eq!(store.update_profile(profiles[2].clone()), Err(ProfileError::NotFound));
        assert_eq!(names(&store), ["Board 2", "board 10"]);
    }

    #[test]
    fn a_duplicate_gets_a_free_name() {
        let store = Fixture::new().open();
        let original = store.save_profile("A", rate(7)).unwrap();
        for name in ["A copy", "A copy 2", "A copy 3"] {
            let copy = store.duplicate_profile(original.id).unwrap();
            assert_eq!((copy.name.as_str(), copy.settings.line.baud_rate), (name, 7));
            assert_ne!(copy.id, original.id);
        }
        assert_eq!(store.duplicate_profile(Uuid::new_v4()), Err(ProfileError::NotFound));
    }

    #[test]
    fn an_exported_file_can_be_imported_elsewhere() {
        let from = Fixture::new().open();
        let mut settings = rate(57_600);
        settings.line.data_bits = DataBits::Seven;
        settings.terminal.timestamps = TimestampMode::Delta;
        from.save_profile("A", settings.clone()).unwrap();
        from.save_profile("B", rate(2)).unwrap();

        let to = Fixture::new().open();
        let kept = to.save_profile("B", rate(1)).unwrap();
        let report = to.import_profiles(from.export_profiles().as_bytes()).unwrap();
        assert_eq!(report, ImportReport { added: 1, replaced: 1 });
        let profiles = to.profiles();
        assert_eq!(profiles[0].settings, settings);
        assert_eq!((profiles[1].id, profiles[1].settings.line.baud_rate), (kept.id, 2));
    }

    #[test]
    fn a_bare_list_of_profiles_is_read_with_its_framing() {
        let store = Fixture::new().open();
        let list = br#"[{"name": "7E2", "settings": {"line": {"dataBits": 7, "stopBits": 2, "parity": "even", "baudRate": -1}}},
                        {"id": "not-a-uuid"}, {}]"#;
        assert_eq!(store.import_profiles(list).unwrap(), ImportReport { added: 2, replaced: 0 });
        assert_eq!(names(&store), ["7E2", "Profile"]);
        let line = &store.profiles()[0].settings.line;
        assert_eq!((line.data_bits, line.stop_bits, line.parity), (DataBits::Seven, StopBits::Two, Parity::Even));
        assert_eq!(line.baud_rate, 115_200);
    }

    #[test]
    fn a_bare_list_keeps_every_setting() {
        let store = Fixture::new().open();
        let list = br#"[
          {
            "id" : "2F0A6E1C-7C0B-4E0B-9B60-0D3E6C1A2B3C",
            "name" : "Everything",
            "settings" : {
              "line" : {
                "baudRate" : 9600,
                "charDelayMs" : 3,
                "dataBits" : 7,
                "dtrOnOpen" : "deassert",
                "flowControl" : "rtsCts",
                "lineDelayMs" : 40,
                "parity" : "odd",
                "rtsOnOpen" : "leave",
                "stopBits" : 2
              },
              "terminal" : {
                "backspaceKey" : "bs",
                "crAsCRLF" : true,
                "emulation" : "none",
                "encoding" : "latin1",
                "lfAsCRLF" : false,
                "localEcho" : true,
                "returnKey" : "crlf",
                "sendMode" : "lineBuffered",
                "textPacing" : "waitForEcho",
                "timestamps" : "delta"
              }
            }
          }
        ]"#;
        assert_eq!(store.import_profiles(list).unwrap(), ImportReport { added: 1, replaced: 0 });
        let expected = SessionSettings {
            line: LineSettings {
                baud_rate: 9600,
                data_bits: DataBits::Seven,
                parity: Parity::Odd,
                stop_bits: StopBits::Two,
                flow_control: FlowControl::RtsCts,
                dtr_on_open: LineStateOnOpen::Deassert,
                rts_on_open: LineStateOnOpen::Leave,
                char_delay_ms: 3,
                line_delay_ms: 40,
            },
            terminal: TerminalSettings {
                emulation: Emulation::None,
                send_mode: SendMode::LineBuffered,
                return_key: LineEnding::Crlf,
                backspace_key: BackspaceKey::Bs,
                lf_as_crlf: false,
                cr_as_crlf: true,
                local_echo: true,
                timestamps: TimestampMode::Delta,
                encoding: TextEncoding::Latin1,
                text_pacing: TextPacing::WaitForEcho,
            },
        };
        assert_eq!(store.profiles()[0].settings, expected);
    }

    #[test]
    fn a_file_that_is_not_profiles_changes_nothing() {
        let store = Fixture::new().open();
        for wrong in ["nonsense", "{}", "[1, 2]", r#"{"format": "other", "profiles": []}"#, r#"{"schemaVersion": 1}"#] {
            assert_eq!(store.import_profiles(wrong.as_bytes()), Err(ImportError::NotProfiles), "{wrong}");
        }
        let newer = br#"{"format": "baudfox-profiles", "version": 2, "profiles": [{"name": "A"}]}"#;
        assert_eq!(store.import_profiles(newer), Err(ImportError::NewerVersion(2)));
        assert!(store.profiles().is_empty());
    }
}
