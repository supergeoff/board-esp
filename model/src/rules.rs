//! Acceptance rules that the firmware and the web simulator share: which commands the network
//! takes, which tones and replays play, which activities keep the board awake.

use crate::{
    board::{Command, StorageState, UpdateStatus, Work},
    mic,
    net_state::Status,
    networks::Auth,
    power_logic::{self, Blocker},
    release::Version,
};

/// The work that a command stands for, if it keeps the board awake.
pub fn work_of(command: &Command) -> Option<Work> {
    match command {
        // « Oublier » counts as a join: a sleep that dropped it would leave the network saved.
        Command::Connect(..) | Command::Forget => Some(Work::Join),
        Command::CheckUpdate | Command::Install => Some(Work::Update),
        Command::Scan | Command::SoakTime => None,
    }
}

/// False for a connect request whose security mode cannot be joined. Scans and forgets always pass.
fn joinable(command: &Command) -> bool {
    match command {
        Command::Connect(_, auth) => !matches!(auth, Auth::Wpa3 | Auth::Unsupported),
        Command::Scan
        | Command::Forget
        | Command::CheckUpdate
        | Command::Install
        | Command::SoakTime => true,
    }
}

/// False for an update command while the network time is not known, since the certificate dates
/// depend on it. `Ready` is the status in which the link is up and the time is known.
fn time_ok_for(command: &Command, status: Status) -> bool {
    match command {
        Command::CheckUpdate | Command::Install | Command::SoakTime => status == Status::Ready,
        Command::Scan | Command::Connect(_, _) | Command::Forget => true,
    }
}

/// Whether the network takes `command`: the radio runs, no command is queued or running, no
/// attempt is in progress, the security mode can be joined, and an update command has the time.
pub fn command_accepted(running: bool, busy: bool, status: Status, command: &Command) -> bool {
    running
        && joinable(command)
        && !busy
        && status != Status::Connecting
        && time_ok_for(command, status)
}

/// Why a tone does not play.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToneRefusal {
    Muted,
    NotReady,
    MicBusy,
}

/// Checks a tone request, in the order of the audio path: muted, codec not ready, microphone busy.
pub fn check_tone(level: u8, ready: bool, mic: Option<mic::State>) -> Result<(), ToneRefusal> {
    if level == 0 {
        Err(ToneRefusal::Muted)
    } else if !ready {
        Err(ToneRefusal::NotReady)
    } else if !matches!(mic, None | Some(mic::State::Idle)) {
        Err(ToneRefusal::MicBusy)
    } else {
        Ok(())
    }
}

/// Whether a "Relire" starts: a clip is saved, no soak test runs, no replay is pending and the
/// microphone is idle.
pub fn replay_accepted(
    storage: StorageState,
    soak: bool,
    pending: bool,
    mic: Option<mic::State>,
) -> bool {
    let has_clip = matches!(storage, StorageState::Ready { clip: true, .. });
    has_clip && !soak && !pending && mic == Some(mic::State::Idle)
}

/// What the board does now, as far as sleeping is concerned.
pub struct SleepInputs {
    pub update: UpdateStatus,
    pub work: Option<Work>,
    pub self_test: bool,
    pub mic: Option<mic::State>,
    pub replay_pending: bool,
    pub tone: bool,
    pub campaign: bool,
    pub soak: bool,
}

/// The activities that run now.
pub fn activity(inputs: SleepInputs) -> power_logic::Activity {
    power_logic::Activity {
        update: inputs.work == Some(Work::Update)
            || matches!(
                inputs.update,
                UpdateStatus::Checking
                    | UpdateStatus::Downloading(_)
                    | UpdateStatus::Verifying
                    | UpdateStatus::Restarting
            ),
        self_test: inputs.self_test,
        recording: matches!(
            inputs.mic,
            Some(mic::State::Recording | mic::State::Waiting)
        ),
        playback: matches!(
            inputs.mic,
            Some(mic::State::PlayingA | mic::State::PlayingB)
        ) || inputs.replay_pending
            || inputs.tone
            || inputs.campaign,
        soak: inputs.soak,
        connecting: inputs.work == Some(Work::Join),
    }
}

/// The answer to a sleep request that the screen loop confirms. `None` for an automatic request
/// that an activity blocked, since the user asked for nothing.
pub fn confirm_sleep(blocker: Option<Blocker>, automatic: bool) -> Option<Result<(), Blocker>> {
    match blocker {
        Some(_) if automatic => None,
        Some(blocker) => Some(Err(blocker)),
        None => Some(Ok(())),
    }
}

/// Whether a check offers `latest`: it is newer than the running version, and it is not the
/// release that the bootloader rolled back.
pub fn update_offered(latest: Version, running: Version, rejected: Option<Version>) -> bool {
    latest > running && rejected != Some(latest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        board::{Command, StorageState, UpdateStatus, Work},
        credentials::Credentials,
        mic::State,
        net_state::{Failure, Status},
        networks::Auth,
        power_logic::Blocker,
        release::Version,
    };

    fn connect(auth: Auth) -> Command {
        Command::Connect(Credentials::new(b"home", b"password1").unwrap(), auth)
    }

    fn all_commands() -> [Command; 6] {
        [
            Command::Scan,
            connect(Auth::Wpa2),
            Command::Forget,
            Command::CheckUpdate,
            Command::Install,
            Command::SoakTime,
        ]
    }

    fn ready_storage(clip: bool) -> StorageState {
        StorageState::Ready {
            used_kib: 4,
            free_kib: 100,
            clip,
        }
    }

    fn inputs() -> SleepInputs {
        SleepInputs {
            update: UpdateStatus::Idle,
            work: None,
            self_test: false,
            mic: Some(State::Idle),
            replay_pending: false,
            tone: false,
            campaign: false,
            soak: false,
        }
    }

    #[test]
    fn work_of_maps_each_command() {
        assert_eq!(work_of(&connect(Auth::Wpa2)), Some(Work::Join));
        assert_eq!(work_of(&Command::Forget), Some(Work::Join));
        assert_eq!(work_of(&Command::CheckUpdate), Some(Work::Update));
        assert_eq!(work_of(&Command::Install), Some(Work::Update));
        assert_eq!(work_of(&Command::Scan), None);
        assert_eq!(work_of(&Command::SoakTime), None);
    }

    #[test]
    fn busy_or_connecting_refuses_a_command() {
        for command in all_commands() {
            assert!(!command_accepted(true, true, Status::Ready, &command));
            assert!(!command_accepted(true, false, Status::Connecting, &command));
        }
        assert!(command_accepted(true, false, Status::Ready, &Command::Scan));
    }

    #[test]
    fn stopped_radio_refuses_a_command() {
        for command in all_commands() {
            assert!(!command_accepted(false, false, Status::Ready, &command));
        }
    }

    #[test]
    fn wpa3_connect_is_refused() {
        for auth in [Auth::Wpa3, Auth::Unsupported] {
            assert!(!command_accepted(
                true,
                false,
                Status::Ready,
                &connect(auth)
            ));
        }
        for auth in [Auth::Open, Auth::Wpa2, Auth::Wpa2Wpa3] {
            assert!(command_accepted(true, false, Status::Ready, &connect(auth)));
        }
    }

    #[test]
    fn update_needs_the_time() {
        let statuses = [
            Status::Unconfigured,
            Status::Fetching,
            Status::Failed(Failure::Radio),
        ];
        for command in [Command::CheckUpdate, Command::Install, Command::SoakTime] {
            for status in statuses {
                assert!(!command_accepted(true, false, status, &command));
            }
            assert!(command_accepted(true, false, Status::Ready, &command));
        }
    }

    #[test]
    fn scan_and_forget_need_no_time() {
        for command in [Command::Scan, Command::Forget, connect(Auth::Open)] {
            for status in [
                Status::Unconfigured,
                Status::Fetching,
                Status::Failed(Failure::Radio),
                Status::Ready,
            ] {
                assert!(command_accepted(true, false, status, &command));
            }
        }
    }

    #[test]
    fn muted_tone_is_refused_first() {
        assert_eq!(
            check_tone(0, false, Some(State::Recording)),
            Err(ToneRefusal::Muted)
        );
        assert_eq!(check_tone(1, false, None), Err(ToneRefusal::NotReady));
        assert_eq!(check_tone(1, true, None), Ok(()));
    }

    #[test]
    fn busy_mic_refuses_a_tone() {
        for state in [
            State::Recording,
            State::Waiting,
            State::PlayingA,
            State::PlayingB,
        ] {
            assert_eq!(check_tone(2, true, Some(state)), Err(ToneRefusal::MicBusy));
        }
        assert_eq!(check_tone(2, true, Some(State::Idle)), Ok(()));
    }

    #[test]
    fn replay_needs_a_clip_and_an_idle_mic() {
        let idle = Some(State::Idle);
        assert!(replay_accepted(ready_storage(true), false, false, idle));
        assert!(!replay_accepted(ready_storage(false), false, false, idle));
        assert!(!replay_accepted(StorageState::Pending, false, false, idle));
        assert!(!replay_accepted(
            StorageState::Unavailable,
            false,
            false,
            idle
        ));
        assert!(!replay_accepted(ready_storage(true), false, false, None));
        assert!(!replay_accepted(
            ready_storage(true),
            false,
            false,
            Some(State::Recording)
        ));
    }

    #[test]
    fn soak_or_pending_replay_refuses_a_replay() {
        let idle = Some(State::Idle);
        assert!(!replay_accepted(ready_storage(true), true, false, idle));
        assert!(!replay_accepted(ready_storage(true), false, true, idle));
    }

    #[test]
    fn forget_blocks_sleep_as_a_join() {
        let work = work_of(&Command::Forget);
        let blocker = crate::power_logic::blocker(activity(SleepInputs { work, ..inputs() }));
        assert_eq!(blocker, Some(Blocker::Connecting));
    }

    #[test]
    fn available_update_does_not_block_sleep() {
        let update = UpdateStatus::Available(Version::parse(b"0.9.0").unwrap());
        assert_eq!(
            crate::power_logic::blocker(activity(SleepInputs { update, ..inputs() })),
            None
        );
        assert_eq!(crate::power_logic::blocker(activity(inputs())), None);
    }

    #[test]
    fn each_running_update_step_blocks_sleep() {
        for update in [
            UpdateStatus::Checking,
            UpdateStatus::Downloading(1),
            UpdateStatus::Verifying,
            UpdateStatus::Restarting,
        ] {
            assert_eq!(
                crate::power_logic::blocker(activity(SleepInputs { update, ..inputs() })),
                Some(Blocker::Update)
            );
        }
        let work = Some(Work::Update);
        assert_eq!(
            crate::power_logic::blocker(activity(SleepInputs { work, ..inputs() })),
            Some(Blocker::Update)
        );
    }

    #[test]
    fn activity_maps_the_other_inputs() {
        let blocker = |inputs| crate::power_logic::blocker(activity(inputs));
        let self_test = SleepInputs {
            self_test: true,
            ..inputs()
        };
        assert_eq!(blocker(self_test), Some(Blocker::SelfTest));
        for mic in [State::Recording, State::Waiting] {
            let mic = Some(mic);
            assert_eq!(
                blocker(SleepInputs { mic, ..inputs() }),
                Some(Blocker::Recording)
            );
        }
        for mic in [State::PlayingA, State::PlayingB] {
            let mic = Some(mic);
            assert_eq!(
                blocker(SleepInputs { mic, ..inputs() }),
                Some(Blocker::Playback)
            );
        }
        let playback = [
            SleepInputs {
                replay_pending: true,
                ..inputs()
            },
            SleepInputs {
                tone: true,
                ..inputs()
            },
            SleepInputs {
                campaign: true,
                ..inputs()
            },
        ];
        for case in playback {
            assert_eq!(blocker(case), Some(Blocker::Playback));
        }
        let soak = SleepInputs {
            soak: true,
            ..inputs()
        };
        assert_eq!(blocker(soak), Some(Blocker::Soak));
    }

    #[test]
    fn blocked_automatic_sleep_is_silent() {
        assert_eq!(confirm_sleep(Some(Blocker::Soak), true), None);
        assert_eq!(confirm_sleep(None, true), Some(Ok(())));
    }

    #[test]
    fn blocked_user_sleep_gives_its_reason() {
        assert_eq!(
            confirm_sleep(Some(Blocker::Soak), false),
            Some(Err(Blocker::Soak))
        );
        assert_eq!(confirm_sleep(None, false), Some(Ok(())));
    }

    fn version(minor: u16) -> Version {
        Version {
            major: 0,
            minor,
            patch: 0,
        }
    }

    #[test]
    fn a_newer_release_is_offered_unless_it_was_rolled_back() {
        let running = version(6);
        assert!(update_offered(version(7), running, None));
        assert!(update_offered(version(7), running, Some(version(5))));
        assert!(!update_offered(version(7), running, Some(version(7))));
        assert!(!update_offered(version(6), running, None));
        assert!(!update_offered(version(5), running, None));
    }
}
