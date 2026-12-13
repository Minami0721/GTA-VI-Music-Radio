use std::sync::{OnceLock, atomic::{AtomicU8, Ordering}};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
};
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Diagnostics::ToolHelp::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Player {
    #[default]
    QqMusic,
    NetEase,
    Spotify,
}

static ACTIVE: AtomicU8 = AtomicU8::new(0);

fn configured() -> (Player, Option<Player>) {
    static CONFIGURED: OnceLock<(Player, Option<Player>)> = OnceLock::new();
    *CONFIGURED.get_or_init(|| {
        let settings = std::fs::read_to_string(crate::our_dir().join("vi_radio.toml")).unwrap_or_default();
        let Some(value) = crate::link::toml_value(&settings, "player") else { return (Player::default(), None); };
        match value.trim_matches(['\'', '"']) {
            "both" => (Player::QqMusic, Some(Player::NetEase)),
            value => (Player::parse(value).unwrap_or_else(|| {
                crate::log("player: invalid player setting; using QQ Music");
                Player::default()
            }), None),
        }
    })
}

#[derive(Clone, Copy)]
struct Process {
    pid: u32,
    parent: u32,
    player: bool,
}

impl Player {
    pub fn current() -> Self {
        configured().0
    }

    pub fn secondary() -> Option<Self> { configured().1 }

    pub fn index(self) -> usize {
        match self { Self::QqMusic => 0, Self::NetEase => 1, Self::Spotify => 2 }
    }

    pub fn active() -> Self {
        [Self::QqMusic, Self::NetEase, Self::Spotify].get(ACTIVE.load(Ordering::Acquire).wrapping_sub(1) as usize)
            .copied().unwrap_or_else(Self::current)
    }

    pub fn set_active(self) { ACTIVE.store(self.index() as u8 + 1, Ordering::Release); }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim_matches(['\'', '"']).to_ascii_lowercase().as_str() {
            "qqmusic" => Some(Self::QqMusic),
            "netease" => Some(Self::NetEase),
            "spotify" => Some(Self::Spotify),
            _ => None,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::QqMusic => "qqmusic",
            Self::NetEase => "netease",
            Self::Spotify => "spotify",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::QqMusic => "QQ Music",
            Self::NetEase => "NetEase Music",
            Self::Spotify => "Spotify",
        }
    }

    fn exe(self) -> &'static str {
        match self {
            Self::QqMusic => "QQMusic.exe",
            Self::NetEase => "cloudmusic.exe",
            Self::Spotify => "Spotify.exe",
        }
    }

    fn matches_session(self, id: &str) -> bool {
        let stem = self.exe().trim_end_matches(".exe");
        id.split(|c: char| !c.is_ascii_alphanumeric())
            .any(|part| part.eq_ignore_ascii_case(stem) || self == Self::NetEase &&
                ["neteasecloudmusic", "163music"].iter().any(|name| part.eq_ignore_ascii_case(name)))
    }

    /// Windows can expose sessions from several apps even when its active card is a browser.
    pub fn session(self, manager: &Manager) -> windows::core::Result<Option<Session>> {
        let sessions = manager.GetSessions()?;
        let mut selected = None;
        for i in 0..sessions.Size()? {
            let session = sessions.GetAt(i)?;
            if session.SourceAppUserModelId().is_ok_and(|id| self.matches_session(&id.to_string_lossy())) {
                if selected.is_some() { return Ok(None); }
                selected = Some(session);
            }
        }
        Ok(selected)
    }

    fn processes(self) -> Vec<Process> {
        let mut processes = Vec::new();
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot as isize == -1 { return processes; }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut ok = Process32FirstW(snapshot, &mut entry) != 0;
            while ok {
                let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
                let name = &entry.szExeFile[..len];
                processes.push(Process {
                    pid: entry.th32ProcessID,
                    parent: entry.th32ParentProcessID,
                    player: name.len() == self.exe().len() && name.iter().zip(self.exe().bytes())
                        .all(|(&a, b)| a <= 127 && (a as u8).eq_ignore_ascii_case(&b)),
                });
                ok = Process32NextW(snapshot, &mut entry) != 0;
            }
            CloseHandle(snapshot);
        }
        processes
    }

    /// Find a root player process so WASAPI includes audio from its helper processes.
    pub fn capture_root(self) -> Option<u32> {
        let processes = self.processes();
        processes.iter().find(|process| process.player &&
            !ancestry(&processes, process.parent).any(|parent| parent.player)).map(|process| process.pid)
    }

    pub fn exe_pids(self) -> Vec<u32> {
        self.processes().into_iter().filter(|process| process.player).map(|process| process.pid).collect()
    }

    /// While capturing, change the mixer only for the captured tree. During recovery, the
    /// client may have been restarted and its new tree owns the same persisted mixer volume.
    pub fn audio_pids(self, root: Option<u32>) -> Vec<u32> {
        let processes = self.processes();
        audio_pids(&processes, root)
    }
}

fn ancestry(processes: &[Process], pid: u32) -> impl Iterator<Item = &Process> {
    let first = processes.iter().find(|process| process.pid == pid && pid != 0);
    std::iter::successors(first, |process| {
        processes.iter().find(|parent| parent.pid == process.parent && parent.pid != 0)
    }).take(processes.len())
}

fn audio_pids(processes: &[Process], root: Option<u32>) -> Vec<u32> {
    processes.iter().filter(|process| ancestry(processes, process.pid).any(|parent| {
        parent.player && root.is_none_or(|pid| parent.pid == pid)
    })).map(|process| process.pid).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_ids_belong_to_the_selected_player() {
        assert!(Player::QqMusic.matches_session("QQMusic.exe"));
        assert!(Player::NetEase.matches_session(r"C:\NetEase\CloudMusic.exe"));
        assert!(Player::NetEase.matches_session("NetEaseCloudMusic"));
        assert!(Player::Spotify.matches_session("SpotifyAB.SpotifyMusic_example!Spotify"));
        assert!(!Player::QqMusic.matches_session("NotQQMusic.exe"));
        assert!(!Player::QqMusic.matches_session("cloudmusic.exe"));
        assert!(!Player::NetEase.matches_session("msedge.exe"));
    }

    #[test]
    fn mixer_tracks_helpers_in_the_captured_tree_only() {
        let p = |pid, parent, player| Process { pid, parent, player };
        let processes = [p(1, 0, true), p(2, 1, false), p(3, 2, false), p(4, 0, true), p(5, 0, false)];
        assert_eq!(audio_pids(&processes, Some(1)), vec![1, 2, 3]);
        assert_eq!(audio_pids(&processes, Some(4)), vec![4]);
        assert_eq!(audio_pids(&processes, Some(6)), Vec::<u32>::new());
        assert_eq!(audio_pids(&processes, None), vec![1, 2, 3, 4]);
    }

    /// Open QQ Music and enable SMTC. With VI_RADIO_CHECK_BOTH set, start both clients.
    /// This starts loopback without changing playback or volume.
    #[test]
    #[ignore]
    fn live_player_session_and_capture() {
        use std::time::{Duration, Instant};
        use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap(); }
        {
            let mgr = Manager::RequestAsync().unwrap().join().unwrap();
            let sessions = mgr.GetSessions().unwrap();
            for i in 0..sessions.Size().unwrap() {
                println!("SMTC app: {}", sessions.GetAt(i).unwrap().SourceAppUserModelId().unwrap());
            }
            let players: &[Player] = if std::env::var_os("VI_RADIO_CHECK_BOTH").is_some() {
                &[Player::QqMusic, Player::NetEase, Player::QqMusic]
            } else { &[Player::QqMusic] };
            players[0].set_active();
            crate::beat::start();
            for &player in players {
                player.set_active();
                let session = player.session(&mgr).unwrap().unwrap_or_else(|| panic!("{} has no unique SMTC session", player.name()));
                let props = session.TryGetMediaPropertiesAsync().unwrap().join().unwrap();
                assert!(!props.Title().unwrap().is_empty(), "Play a track in {} before running the smoke test", player.name());
                let root = player.capture_root().unwrap_or_else(|| panic!("{} is not running", player.name()));
                let deadline = Instant::now() + Duration::from_secs(8);
                while crate::beat::capture_pid() != Some(root) && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(50));
                }
                assert_eq!(crate::beat::capture_pid(), Some(root), "WASAPI loopback did not switch to {}", player.name());
                println!("{} media session and loopback ready", player.name());
            }
            assert!(crate::beat::stop(), "Capture did not stop");
        }
        unsafe { CoUninitialize(); }
    }
}
