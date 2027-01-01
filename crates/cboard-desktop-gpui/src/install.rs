//! Replacing the installed app with a downloaded release, and opening it again. Everything here but
//! the start of the last process works the same on every machine, so it can be tested on any.
//!
//! INV: whatever goes wrong, the installed version stays and is opened again, and a note says why.

use cboard_release::update::Downloaded;
use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// A copy of the app that can replace itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// Installed by the Windows installer.
    Msi,
    /// The `.app` bundle.
    MacApp(PathBuf),
    /// The AppImage file.
    AppImage(PathBuf),
}

/// What tells how this copy got here.
pub struct Facts<'a> {
    pub os: &'a str,
    pub debug: bool,
    pub exe: &'a Path,
    /// Where the Windows installer put cboard.
    pub msi_folders: &'a [PathBuf],
    pub appimage: Option<&'a Path>,
    pub appdir: Option<&'a Path>,
}

/// None for a copy that only the download page can update: a dev build, a `.deb`, `.tar.gz` or
/// `.zip` copy, or one in a place it cannot write.
pub fn target(facts: &Facts, writable: impl Fn(&Path) -> bool) -> Option<Target> {
    if facts.debug {
        return None;
    }
    match facts.os {
        "windows" => {
            let installed = facts.exe.file_name()? == "cboard.exe"
                && facts
                    .msi_folders
                    .iter()
                    .any(|folder| facts.exe.parent() == Some(folder));
            installed.then_some(Target::Msi)
        }
        "macos" => {
            let macos = facts.exe.parent()?;
            let contents = macos.parent()?;
            let bundle = contents.parent()?;
            let is_bundle = macos.ends_with("MacOS")
                && contents.ends_with("Contents")
                && bundle.extension()? == "app";
            // A disk image, or the read-only copy macOS runs a quarantined app from.
            let borrowed = bundle.starts_with("/Volumes")
                || bundle
                    .components()
                    .any(|c| c.as_os_str() == "AppTranslocation");
            (is_bundle && !borrowed && writable(bundle.parent()?))
                .then(|| Target::MacApp(bundle.to_owned()))
        }
        "linux" => {
            let (image, appdir) = (facts.appimage?, facts.appdir?);
            // Another program's AppImage passes its variables on to what it starts.
            (facts.exe.starts_with(appdir) && writable(image.parent()?))
                .then(|| Target::AppImage(image.to_owned()))
        }
        _ => None,
    }
}

/// How this copy got here.
pub fn detect() -> Option<Target> {
    let exe = std::env::current_exe().ok()?;
    let var = |name| std::env::var_os(name).filter(|v| !v.is_empty());
    let appimage = var("APPIMAGE").map(PathBuf::from).filter(|p| p.is_file());
    let appdir = var("APPDIR").map(PathBuf::from);
    let facts = Facts {
        os: std::env::consts::OS,
        debug: cfg!(debug_assertions),
        exe: &exe,
        msi_folders: &msi_folders(),
        appimage: appimage.as_deref(),
        appdir: appdir.as_deref(),
    };
    target(&facts, |folder| scratch(folder).map(fs::remove_dir).is_ok())
}

#[cfg(not(windows))]
fn msi_folders() -> Vec<PathBuf> {
    Vec::new()
}

/// The folder `packaging/main.wxs` recorded, and its default one.
#[cfg(windows)]
fn msi_folders() -> Vec<PathBuf> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (key, name) = (wide(r"Software\codyn06\cboard"), wide("InstallDir"));
    let mut value = [0u16; 1024];
    let mut bytes = std::mem::size_of_val(&value) as u32;
    // SAFETY: the strings end in zero, and `bytes` is the size of `value`.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            value.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    let mut folders = Vec::new();
    if status == 0 {
        let text: Vec<u16> = value.iter().copied().take_while(|c| *c != 0).collect();
        folders.push(PathBuf::from(String::from_utf16_lossy(&text)));
    }
    if let Some(programs) = std::env::var_os("ProgramFiles") {
        folders.push(PathBuf::from(programs).join("cboard"));
    }
    folders
}

/// The process to start last. It waits for this app to end.
pub struct Run {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub envs: Vec<(&'static str, OsString)>,
    pub env_remove: Vec<&'static str>,
    pub cwd: Option<PathBuf>,
}

impl Run {
    /// Starts it, with no window and nothing shared with this app.
    pub fn start(&self) -> io::Result<()> {
        let mut command = Command::new(&self.program);
        command
            .args(&self.args)
            .envs(self.envs.iter().cloned())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for name in &self.env_remove {
            command.env_remove(name);
        }
        if let Some(cwd) = &self.cwd {
            command.current_dir(cwd);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
        }
        command.spawn().map(drop)
    }
}

/// The Windows programs the helper uses, by full path.
pub struct Tools {
    pub powershell: PathBuf,
    pub msiexec: PathBuf,
}

impl Tools {
    pub fn system() -> Self {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let system = PathBuf::from(root).join("System32");
        Self {
            powershell: system.join(r"WindowsPowerShell\v1.0\powershell.exe"),
            msiexec: system.join("msiexec.exe"),
        }
    }
}

/// What to install, and how to open the app afterwards.
pub struct Restart<'a> {
    pub file: &'a Downloaded,
    pub version: &'a str,
    /// Where to say why it did not work.
    pub note: &'a Path,
    /// The app to wait for.
    pub pid: u32,
    pub exe: &'a Path,
    /// What the app was started with.
    pub args: &'a [OsString],
}

/// Outlives the app: waits for it to end, so that its exe is free, runs the installer and opens the
/// app again. The installer asks for administrator approval itself. While it runs, the handle keeps
/// anyone from writing, renaming or deleting the file that was checked. Only .NET calls, because
/// cmdlets can fail to load when PowerShell 7 started the app.
const HELPER: &str = r"$ErrorActionPreference = 'Stop'
try {
  if (-not [Diagnostics.Process]::GetProcessById([int]$env:CBOARD_UPDATE_PID).WaitForExit(120000)) { exit 1 }
} catch [ArgumentException] {}
$failed = $null
$file = $null
try {
  $file = [IO.File]::Open($env:CBOARD_UPDATE_FILE, 'Open', 'Read', 'Read')
  $sum = [BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash($file)).Replace('-', '')
  if ($sum -ne $env:CBOARD_UPDATE_SHA256) { throw 'The downloaded file changed after it was checked.' }
  $setup = New-Object Diagnostics.ProcessStartInfo
  $setup.FileName = $env:CBOARD_UPDATE_MSIEXEC
  $setup.Arguments = '/i ' + [char]34 + $env:CBOARD_UPDATE_FILE + [char]34 + ' /passive /norestart'
  $setup.UseShellExecute = $false
  $run = [Diagnostics.Process]::Start($setup)
  $run.WaitForExit()
  if ($run.ExitCode -eq 1602) { throw 'The installation was cancelled.' }
  if ($run.ExitCode -eq 3010) { throw 'Restart Windows to finish the update.' }
  if ($run.ExitCode -ne 0) { throw ('Windows Installer stopped with code ' + $run.ExitCode + '.') }
} catch {
  $failed = $_.Exception.GetBaseException().Message
} finally {
  if ($file) { $file.Dispose() }
}
if ($failed) { [IO.File]::WriteAllText($env:CBOARD_UPDATE_NOTE, $env:CBOARD_UPDATE_VERSION + [char]10 + $failed) }
$app = New-Object Diagnostics.ProcessStartInfo
$app.FileName = $env:CBOARD_UPDATE_APP
$app.Arguments = $env:CBOARD_UPDATE_ARGS
$app.UseShellExecute = $false
foreach ($name in @($app.EnvironmentVariables.Keys)) {
  if ($name -like 'CBOARD_UPDATE_*') { $app.EnvironmentVariables.Remove($name) }
}
[void][Diagnostics.Process]::Start($app)
";

pub fn windows_helper(tools: &Tools, restart: &Restart) -> Run {
    let args: Vec<String> = restart
        .args
        .iter()
        .map(|a| windows_quote(&a.to_string_lossy()))
        .collect();
    Run {
        program: tools.powershell.clone(),
        args: ["-NoProfile", "-NonInteractive", "-Command", HELPER]
            .map(OsString::from)
            .to_vec(),
        envs: vec![
            ("CBOARD_UPDATE_PID", restart.pid.to_string().into()),
            ("CBOARD_UPDATE_FILE", restart.file.path.clone().into()),
            ("CBOARD_UPDATE_SHA256", restart.file.sha256.clone().into()),
            ("CBOARD_UPDATE_VERSION", restart.version.into()),
            ("CBOARD_UPDATE_NOTE", restart.note.into()),
            ("CBOARD_UPDATE_MSIEXEC", tools.msiexec.clone().into()),
            ("CBOARD_UPDATE_APP", restart.exe.into()),
            ("CBOARD_UPDATE_ARGS", args.join(" ").into()),
        ],
        env_remove: Vec::new(),
        // Not the install folder, which a working directory would hold open.
        cwd: tools
            .powershell
            .parent()
            .filter(|p| p.is_dir())
            .map(Path::to_owned),
    }
}

/// One argument as a Windows program splits its command line.
pub fn windows_quote(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_owned();
    }
    let mut quoted = String::from('"');
    let mut backslashes = 0;
    for c in arg.chars() {
        if c == '"' {
            // Backslashes before a quote count double.
            quoted.extend(std::iter::repeat_n('\\', backslashes + 1));
        }
        backslashes = if c == '\\' { backslashes + 1 } else { 0 };
        quoted.push(c);
    }
    quoted.extend(std::iter::repeat_n('\\', backslashes));
    quoted.push('"');
    quoted
}

/// Waits a minute at most for process `$1`, then becomes the rest of the line.
const WAIT_THEN_OPEN: &str = "i=0; while kill -0 \"$1\" 2>/dev/null; do i=$((i+1)); \
     [ $i -gt 300 ] && exit 1; sleep 0.2; done; shift; exec \"$@\"";

/// Opens a replaced (or, after a failure, untouched) app on Linux and macOS.
pub fn relaunch(restart: &Restart, target: &Target) -> Run {
    let mut args: Vec<OsString> = vec![
        "-c".into(),
        WAIT_THEN_OPEN.into(),
        "sh".into(),
        restart.pid.to_string().into(),
    ];
    match target {
        Target::MacApp(bundle) => {
            args.extend(["/usr/bin/open".into(), "-n".into()]);
            args.push(bundle.into());
            args.push("--args".into());
        }
        Target::AppImage(image) => args.push(image.into()),
        Target::Msi => args.push(restart.exe.into()),
    }
    args.extend(restart.args.iter().cloned());
    Run {
        program: "/bin/sh".into(),
        args,
        envs: Vec::new(),
        env_remove: vec!["APPIMAGE", "APPDIR", "ARGV0", "OWD"],
        cwd: Some("/".into()),
    }
}

/// A new folder in `parent` with a name nobody can guess.
fn scratch(parent: &Path) -> io::Result<PathBuf> {
    scratch_named(parent, ".cboard-update-")
}

pub(crate) fn scratch_named(parent: &Path, prefix: &str) -> io::Result<PathBuf> {
    let mut name = [0; 8];
    getrandom::fill(&mut name).map_err(io::Error::other)?;
    let name: String = name.iter().map(|b| format!("{b:02x}")).collect();
    let dir = parent.join(format!("{prefix}{name}"));
    fs::create_dir(&dir)?;
    Ok(dir)
}

fn not_replaced(e: impl std::fmt::Display) -> String {
    format!("The app could not be replaced: {e}.")
}

/// Puts the downloaded AppImage in the place of `at`, by rename.
pub fn swap_app_image(file: &Downloaded, at: &Path) -> Result<(), String> {
    let folder = at
        .parent()
        .ok_or_else(|| not_replaced("it has no folder"))?;
    let work = scratch(folder).map_err(not_replaced)?;
    let swapped = (|| {
        // Copied next to the app first: a rename does not cross file systems.
        let new = work.join("new");
        fs::copy(&file.path, &new).map_err(not_replaced)?;
        Downloaded {
            path: new.clone(),
            ..file.clone()
        }
        .check()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(at).map_err(not_replaced)?.permissions().mode();
            fs::set_permissions(&new, fs::Permissions::from_mode(mode | 0o755))
                .map_err(not_replaced)?;
        }
        fs::rename(&new, at).map_err(not_replaced)
    })();
    let _ = fs::remove_dir_all(&work);
    swapped
}

/// Puts the app unpacked from `file` in the place of `bundle`, keeping the old one until that has
/// worked.
pub fn swap_bundle(
    file: &Downloaded,
    bundle: &Path,
    unpack: impl FnOnce(&Path, &Path) -> Result<(), String>,
    mut rename: impl FnMut(&Path, &Path) -> io::Result<()>,
) -> Result<(), String> {
    file.check()?;
    let folder = bundle
        .parent()
        .ok_or_else(|| not_replaced("it has no folder"))?;
    let work = scratch(folder).map_err(not_replaced)?;
    let old = work.join("old.app");
    let swapped = (|| {
        unpack(&file.path, &work)?;
        let new = work.join("cboard.app");
        if !new.join("Contents/MacOS/cboard").is_file() {
            return Err(not_replaced("the download holds no app"));
        }
        rename(bundle, &old).map_err(not_replaced)?;
        rename(&new, bundle).map_err(|e| match rename(&old, bundle) {
            Ok(()) => not_replaced(e),
            Err(_) => format!("{} The old app is in {}.", not_replaced(e), old.display()),
        })
    })();
    // Never delete the only copy of the app.
    if bundle.exists() {
        let _ = fs::remove_dir_all(&work);
    }
    swapped
}

/// Unpacks a `.tar.gz` with the system's `tar`.
pub fn unpack(archive: &Path, into: &Path) -> Result<(), String> {
    let tar = if cfg!(target_os = "macos") {
        "/usr/bin/tar"
    } else {
        "tar"
    };
    let status = Command::new(tar)
        .arg("-xzf")
        .arg(archive)
        .arg("-C")
        .arg(into)
        .status()
        .map_err(not_replaced)?;
    if !status.success() {
        return Err(not_replaced("the download could not be unpacked"));
    }
    Ok(())
}

/// The version an install failed for and why, once.
pub fn read_note(note: &Path) -> Option<(String, String)> {
    let text = fs::read_to_string(note).ok()?;
    let _ = fs::remove_file(note);
    let (version, reason) = text.split_once('\n')?;
    Some((version.trim().to_owned(), reason.trim().to_owned()))
}

pub fn write_note(note: &Path, version: &str, reason: &str) {
    if let Err(e) = fs::write(note, format!("{version}\n{reason}")) {
        cboard_core::log_error!("cboard: cannot write {}: {e}", note.display());
    }
}

#[cfg(test)]
mod tests;
