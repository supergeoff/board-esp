//! Wi-Fi state machine: what the board does next, given what happened.
//!
//! This file uses `core` only, so `rustc --test` runs its tests on the Mac. `net.rs` includes it,
//! performs the effects it returns and feeds the results back as events.

/// Why a step failed. The status line shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The radio, the flash or the controller could not run the step.
    Radio,
    /// The access point refused the password.
    Auth,
    /// The link came up without an address, or the access point did not answer.
    Dhcp,
    /// The HTTPS time request failed. The link stays up.
    Time,
}

/// What the status line shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Unconfigured,
    Connecting,
    Fetching,
    Ready,
    Failed(Failure),
}

/// Kind of a screen command, without its data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Scan,
    Connect,
    Forget,
}

/// Something that happened: a command, a result of the radio or the time request, or a timer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// Start-up, once the saved record has been read.
    Boot { saved: bool },
    /// The screen sent a command.
    Command(Kind),
    /// The screen asked for a network whose security mode cannot be joined. The phase does not
    /// change, so a retry or refresh timer that is already armed still fires.
    Unsupported,
    /// Association and DHCP finished: the link has an address.
    IpUp,
    /// The access point refused the connection because of the password.
    AuthFailed,
    /// The link did not come up with an address, or the access point never answered.
    DhcpFailed,
    /// The radio refused a call.
    RadioFailed,
    /// The link dropped after it had been up.
    Lost,
    /// The typed credentials were written to flash.
    Saved,
    /// The saved record was erased.
    Erased,
    /// The time was read and set.
    TimeOk,
    /// The time request failed.
    TimeFailed,
    /// A retry or refresh timer ran out.
    Timer,
}

/// What the hardware layer does for a transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Scan the air and publish the result.
    Scan,
    /// Join a network. `screen` is true for the network typed on the board, false for the saved one.
    Connect { screen: bool },
    /// Write the typed credentials to flash. Only after the link has an address.
    Save,
    /// Erase the saved record.
    Erase,
    /// Drop the link.
    Disconnect,
    /// Read the time over HTTPS and set the clock.
    FetchTime,
    /// Start a timer that sends `Event::Timer` after this many seconds.
    RetryIn(u32),
    /// Start the hourly time refresh that sends `Event::Timer` after this many seconds.
    RefreshIn(u32),
}

/// Where the machine stands. `saved` tells whether a record exists, so a failed attempt knows
/// whether the saved network is retried.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// No saved network and nothing running.
    Unconfigured,
    /// An attempt runs. `screen` is true when the screen asked for it.
    Connecting { screen: bool, saved: bool },
    /// The link has an address and the time request runs.
    Fetching,
    /// The link is up and the time is known.
    Ready,
    /// A step failed. The link is up only for `Failure::Time`.
    Failed { failure: Failure, saved: bool },
}

/// Seconds before a failed attempt or time request is tried again.
const RETRY_SECS: u32 = 30;
/// Seconds between two time requests while the link stays up.
const REFRESH_SECS: u32 = 3_600;

impl Phase {
    /// Moves to the next phase. The effect, if any, is run by the hardware layer.
    ///
    /// While an attempt runs, a command is refused: the phase and the effect stay as they are.
    pub fn next(self, event: Event) -> (Phase, Option<Effect>) {
        if self.busy() && matches!(event, Event::Command(_)) {
            return (self, None);
        }
        match event {
            Event::Boot { saved: false } => (self, None),
            Event::Boot { saved: true } => (
                Phase::auto_attempt(),
                Some(Effect::Connect { screen: false }),
            ),
            Event::Command(Kind::Scan) => (self, Some(Effect::Scan)),
            Event::Command(Kind::Connect) => (
                Phase::Connecting {
                    screen: true,
                    saved: self.saved(),
                },
                Some(Effect::Connect { screen: true }),
            ),
            Event::Command(Kind::Forget) => (Phase::Unconfigured, Some(Effect::Erase)),
            Event::Unsupported => (self, None),
            Event::IpUp => match self {
                Phase::Connecting { screen: true, .. } => (Phase::Fetching, Some(Effect::Save)),
                Phase::Connecting { screen: false, .. } => {
                    (Phase::Fetching, Some(Effect::FetchTime))
                }
                _ => (self, None),
            },
            Event::Saved => match self {
                Phase::Fetching => (self, Some(Effect::FetchTime)),
                _ => (self, None),
            },
            Event::AuthFailed => self.attempt_failed(Failure::Auth),
            Event::DhcpFailed => self.attempt_failed(Failure::Dhcp),
            Event::RadioFailed => self.attempt_failed(Failure::Radio),
            Event::Lost => match self {
                Phase::Fetching | Phase::Ready | Phase::Failed { saved: true, .. } => (
                    Phase::auto_attempt(),
                    Some(Effect::Connect { screen: false }),
                ),
                _ => (self, None),
            },
            Event::Erased => (Phase::Unconfigured, Some(Effect::Disconnect)),
            Event::TimeOk => match self {
                Phase::Fetching => (Phase::Ready, Some(Effect::RefreshIn(REFRESH_SECS))),
                _ => (self, None),
            },
            Event::TimeFailed => match self {
                Phase::Fetching => (
                    Phase::Failed {
                        failure: Failure::Time,
                        saved: true,
                    },
                    Some(Effect::RetryIn(RETRY_SECS)),
                ),
                _ => (self, None),
            },
            Event::Timer => match self {
                Phase::Ready
                | Phase::Failed {
                    failure: Failure::Time,
                    ..
                } => (Phase::Fetching, Some(Effect::FetchTime)),
                Phase::Failed { saved: true, .. } => (
                    Phase::auto_attempt(),
                    Some(Effect::Connect { screen: false }),
                ),
                _ => (self, None),
            },
        }
    }

    /// What the status line shows in this phase.
    pub fn status(self) -> Status {
        match self {
            Phase::Unconfigured => Status::Unconfigured,
            Phase::Connecting { .. } => Status::Connecting,
            Phase::Fetching => Status::Fetching,
            Phase::Ready => Status::Ready,
            Phase::Failed { failure, .. } => Status::Failed(failure),
        }
    }

    /// The automatic attempt, which always uses the saved record.
    fn auto_attempt() -> Phase {
        Phase::Connecting {
            screen: false,
            saved: true,
        }
    }

    fn busy(self) -> bool {
        matches!(self, Phase::Connecting { .. })
    }

    /// Whether a saved record exists in this phase. A link that is up always has one.
    fn saved(self) -> bool {
        match self {
            Phase::Unconfigured => false,
            Phase::Connecting { saved, .. } | Phase::Failed { saved, .. } => saved,
            Phase::Fetching | Phase::Ready => true,
        }
    }

    /// A failed attempt is retried after `RETRY_SECS` only when a saved record exists.
    fn attempt_failed(self, failure: Failure) -> (Phase, Option<Effect>) {
        match self {
            Phase::Connecting { saved, .. } => (
                Phase::Failed { failure, saved },
                saved.then_some(Effect::RetryIn(RETRY_SECS)),
            ),
            _ => (self, None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_only_after_ip() {
        let (attempt, effect) = Phase::Unconfigured.next(Event::Command(Kind::Connect));
        assert_eq!(
            attempt,
            Phase::Connecting {
                screen: true,
                saved: false
            }
        );
        assert_eq!(effect, Some(Effect::Connect { screen: true }));

        // A wrong password never writes the record.
        let (failed, effect) = attempt.next(Event::AuthFailed);
        assert_eq!(
            failed,
            Phase::Failed {
                failure: Failure::Auth,
                saved: false
            }
        );
        assert_eq!(effect, None);

        // The address is what allows the write, and the time request follows it.
        let (fetching, effect) = attempt.next(Event::IpUp);
        assert_eq!(fetching, Phase::Fetching);
        assert_eq!(effect, Some(Effect::Save));
        let (_, effect) = fetching.next(Event::Saved);
        assert_eq!(effect, Some(Effect::FetchTime));

        // The automatic attempt never writes the record again.
        let (_, effect) = Phase::Connecting {
            screen: false,
            saved: true,
        }
        .next(Event::IpUp);
        assert_eq!(effect, Some(Effect::FetchTime));
    }

    #[test]
    fn busy_rejects_command() {
        let attempt = Phase::Connecting {
            screen: false,
            saved: true,
        };
        for kind in [Kind::Scan, Kind::Connect, Kind::Forget] {
            assert_eq!(attempt.next(Event::Command(kind)), (attempt, None));
        }
        let typed = Phase::Connecting {
            screen: true,
            saved: false,
        };
        assert_eq!(typed.next(Event::Command(Kind::Connect)), (typed, None));
        // Between attempts and once connected, a scan is allowed and keeps the phase.
        let waiting = Phase::Failed {
            failure: Failure::Dhcp,
            saved: true,
        };
        assert_eq!(
            waiting.next(Event::Command(Kind::Scan)),
            (waiting, Some(Effect::Scan))
        );
        assert_eq!(
            Phase::Ready.next(Event::Command(Kind::Scan)),
            (Phase::Ready, Some(Effect::Scan))
        );
    }

    #[test]
    fn retry_after_failure() {
        let (failed, effect) = Phase::Connecting {
            screen: true,
            saved: true,
        }
        .next(Event::DhcpFailed);
        assert_eq!(
            failed,
            Phase::Failed {
                failure: Failure::Dhcp,
                saved: true
            }
        );
        assert_eq!(effect, Some(Effect::RetryIn(30)));

        // The timer starts the saved network again. Nothing was erased on the way.
        let (retry, effect) = failed.next(Event::Timer);
        assert_eq!(
            retry,
            Phase::Connecting {
                screen: false,
                saved: true
            }
        );
        assert_eq!(effect, Some(Effect::Connect { screen: false }));

        // An automatic attempt that fails is retried too.
        let (_, effect) = Phase::Connecting {
            screen: false,
            saved: true,
        }
        .next(Event::AuthFailed);
        assert_eq!(effect, Some(Effect::RetryIn(30)));

        // Without a saved record, a failed attempt waits for the screen.
        let (none, effect) = Phase::Connecting {
            screen: true,
            saved: false,
        }
        .next(Event::RadioFailed);
        assert_eq!(
            none,
            Phase::Failed {
                failure: Failure::Radio,
                saved: false
            }
        );
        assert_eq!(effect, None);
    }

    #[test]
    fn forget_disconnects() {
        let (phase, effect) = Phase::Ready.next(Event::Command(Kind::Forget));
        assert_eq!(phase, Phase::Unconfigured);
        assert_eq!(effect, Some(Effect::Erase));

        let (phase, effect) = phase.next(Event::Erased);
        assert_eq!(phase, Phase::Unconfigured);
        assert_eq!(effect, Some(Effect::Disconnect));

        // A retry armed before the erase does nothing afterwards.
        let (phase, effect) = Phase::Unconfigured.next(Event::Timer);
        assert_eq!(phase, Phase::Unconfigured);
        assert_eq!(effect, None);
    }

    #[test]
    fn boot_reads_record() {
        assert_eq!(
            Phase::Unconfigured.next(Event::Boot { saved: false }),
            (Phase::Unconfigured, None)
        );
        assert_eq!(
            Phase::Unconfigured.next(Event::Boot { saved: true }),
            (
                Phase::Connecting {
                    screen: false,
                    saved: true
                },
                Some(Effect::Connect { screen: false })
            )
        );
    }

    #[test]
    fn lost_link_reconnects() {
        let (phase, effect) = Phase::Ready.next(Event::Lost);
        assert_eq!(
            phase,
            Phase::Connecting {
                screen: false,
                saved: true
            }
        );
        assert_eq!(effect, Some(Effect::Connect { screen: false }));
        assert_eq!(
            Phase::Unconfigured.next(Event::Lost),
            (Phase::Unconfigured, None)
        );
    }

    #[test]
    fn time_failure_keeps_link() {
        let (phase, effect) = Phase::Fetching.next(Event::TimeFailed);
        assert_eq!(
            phase,
            Phase::Failed {
                failure: Failure::Time,
                saved: true
            }
        );
        assert_eq!(effect, Some(Effect::RetryIn(30)));
        // The retry asks for the time again and does not reconnect.
        assert_eq!(
            phase.next(Event::Timer),
            (Phase::Fetching, Some(Effect::FetchTime))
        );
        // A link drop during the wait reconnects.
        let (_, effect) = phase.next(Event::Lost);
        assert_eq!(effect, Some(Effect::Connect { screen: false }));
    }

    #[test]
    fn time_refreshes_hourly() {
        let (phase, effect) = Phase::Fetching.next(Event::TimeOk);
        assert_eq!(phase, Phase::Ready);
        assert_eq!(effect, Some(Effect::RefreshIn(3600)));
        assert_eq!(
            phase.next(Event::Timer),
            (Phase::Fetching, Some(Effect::FetchTime))
        );
    }

    #[test]
    fn unsupported_keeps_phase() {
        // A refused network changes no phase, so `set_phase` keeps the timer already armed.
        let waiting = Phase::Failed {
            failure: Failure::Dhcp,
            saved: true,
        };
        assert_eq!(waiting.next(Event::Unsupported), (waiting, None));
        assert_eq!(Phase::Ready.next(Event::Unsupported), (Phase::Ready, None));
        let time = Phase::Failed {
            failure: Failure::Time,
            saved: true,
        };
        assert_eq!(time.next(Event::Unsupported), (time, None));
        let attempt = Phase::Connecting {
            screen: true,
            saved: true,
        };
        assert_eq!(attempt.next(Event::Unsupported), (attempt, None));
        assert_eq!(
            Phase::Unconfigured.next(Event::Unsupported),
            (Phase::Unconfigured, None)
        );

        // The timers armed before the refusal still lead to their next step.
        assert_eq!(
            waiting.next(Event::Timer),
            (
                Phase::Connecting {
                    screen: false,
                    saved: true
                },
                Some(Effect::Connect { screen: false })
            )
        );
        assert_eq!(
            Phase::Ready.next(Event::Timer),
            (Phase::Fetching, Some(Effect::FetchTime))
        );
        assert_eq!(
            time.next(Event::Timer),
            (Phase::Fetching, Some(Effect::FetchTime))
        );
    }

    #[test]
    fn status_line() {
        assert_eq!(Phase::Unconfigured.status(), Status::Unconfigured);
        assert_eq!(
            Phase::Connecting {
                screen: false,
                saved: true
            }
            .status(),
            Status::Connecting
        );
        assert_eq!(Phase::Fetching.status(), Status::Fetching);
        assert_eq!(Phase::Ready.status(), Status::Ready);
        assert_eq!(
            Phase::Failed {
                failure: Failure::Time,
                saved: true
            }
            .status(),
            Status::Failed(Failure::Time)
        );
    }
}
