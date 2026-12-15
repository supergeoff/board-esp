use core::fmt;

pub const ADDRESS: u8 = 0x34;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChargeStage {
    Trickle,
    PreCharge,
    ConstantCurrent,
    ConstantVoltage,
    Done,
    Stopped,
    Unknown(u8),
}

impl ChargeStage {
    fn from_status(status: u8) -> Self {
        match status & 7 {
            0 => Self::Trickle,
            1 => Self::PreCharge,
            2 => Self::ConstantCurrent,
            3 => Self::ConstantVoltage,
            4 => Self::Done,
            5 => Self::Stopped,
            code => Self::Unknown(code),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Telemetry {
    pub battery_percent: Option<u8>,
    pub charge_stage: ChargeStage,
    pub aldo1_enabled: bool,
    pub aldo1_setpoint_mv: Option<u16>,
}

impl fmt::Display for Telemetry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.battery_percent {
            Some(percent) => write!(f, "battery={percent}%")?,
            None => f.write_str("battery=absent")?,
        }
        let aldo1 = if self.aldo1_enabled { "on" } else { "off" };
        write!(
            f,
            " charger={:?} ALDO1={aldo1} setpoint=",
            self.charge_stage
        )?;
        match self.aldo1_setpoint_mv {
            Some(mv) => write!(f, "{mv}mV"),
            None => f.write_str("unknown"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error<E> {
    Read { register: u8, source: E },
    UnexpectedId(u8),
    InvalidBatteryPercent(u8),
}

async fn read_register<E>(
    read: &mut impl AsyncFnMut(u8, &[u8], &mut [u8]) -> Result<(), E>,
    register: u8,
) -> Result<u8, Error<E>> {
    let mut value = [0];
    read(ADDRESS, &[register], &mut value)
        .await
        .map_err(|source| Error::Read { register, source })?;
    Ok(value[0])
}

pub async fn probe<E>(
    read: &mut impl AsyncFnMut(u8, &[u8], &mut [u8]) -> Result<(), E>,
) -> Result<u8, Error<E>> {
    let id = read_register(read, 0x03).await?;
    if id == 0x4a {
        Ok(id)
    } else {
        Err(Error::UnexpectedId(id))
    }
}

pub async fn sample<E>(
    read: &mut impl AsyncFnMut(u8, &[u8], &mut [u8]) -> Result<(), E>,
) -> Result<Telemetry, Error<E>> {
    let status = read_register(read, 0x00).await?;
    let battery_percent = if status & 8 != 0 {
        let value = read_register(read, 0xa4).await?;
        if value > 100 {
            return Err(Error::InvalidBatteryPercent(value));
        }
        Some(value)
    } else {
        None
    };
    let charge_stage = ChargeStage::from_status(read_register(read, 1).await?);
    let aldo1_enabled = read_register(read, 0x90).await? & 1 != 0;
    let code = read_register(read, 0x92).await? & 0x1f;
    let aldo1_setpoint_mv = if code < 31 {
        Some(500 + 100 * u16::from(code))
    } else {
        None
    };
    Ok(Telemetry {
        battery_percent,
        charge_stage,
        aldo1_enabled,
        aldo1_setpoint_mv,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::{
        future::Future,
        pin::pin,
        task::{Context, Poll, Waker},
    };

    fn ready<T>(future: impl Future<Output = T>) -> T {
        match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(value) => value,
            Poll::Pending => panic!("scripted transport unexpectedly suspended"),
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Fault {
        Nack,
        Timeout,
    }

    fn script<T>(
        steps: &[(u8, Result<u8, Fault>)],
        run: impl FnOnce(&mut dyn FnMut(u8, &[u8], &mut [u8]) -> Result<(), Fault>) -> T,
    ) -> T {
        let mut steps = steps.iter();
        let result = run(&mut |addr, write, read| {
            let &(reg, value) = steps.next().expect("unexpected transaction");
            assert_eq!(addr, 0x34);
            assert_eq!(write, [reg]);
            assert_eq!(read.len(), 1);
            read[0] = value?;
            Ok(())
        });
        assert!(steps.next().is_none());
        result
    }

    #[test]
    fn telemetry_log_distinguishes_zero_from_absent() {
        let mut sample = Telemetry {
            battery_percent: Some(0),
            charge_stage: ChargeStage::ConstantVoltage,
            aldo1_enabled: true,
            aldo1_setpoint_mv: Some(3300),
        };
        assert_eq!(
            sample.to_string(),
            "battery=0% charger=ConstantVoltage ALDO1=on setpoint=3300mV"
        );

        sample.battery_percent = None;
        sample.charge_stage = ChargeStage::Stopped;
        sample.aldo1_enabled = false;
        sample.aldo1_setpoint_mv = None;
        assert_eq!(
            sample.to_string(),
            "battery=absent charger=Stopped ALDO1=off setpoint=unknown"
        );
    }

    #[test]
    fn probe_reads_id() {
        assert_eq!(
            script(&[(3, Ok(0x4a))], |r| ready(probe(&mut async |a, w, b| r(
                a, w, b
            )))),
            Ok(0x4a)
        );
    }

    #[test]
    fn wrong_id_stops_at_probe() {
        assert_eq!(
            script(&[(3, Ok(0))], |r| ready(probe(&mut async |a, w, b| r(
                a, w, b
            )))),
            Err(Error::UnexpectedId(0))
        );
    }

    fn read_sample(steps: &[(u8, Result<u8, Fault>)]) -> Result<Telemetry, Error<Fault>> {
        script(steps, |r| ready(sample(&mut async |a, w, b| r(a, w, b))))
    }

    #[test]
    fn absent_skips_gauge() {
        let value =
            read_sample(&[(0, Ok(0x10)), (1, Ok(5)), (0x90, Ok(0xfe)), (0x92, Ok(28))]).unwrap();
        assert_eq!(
            value,
            Telemetry {
                battery_percent: None,
                charge_stage: ChargeStage::Stopped,
                aldo1_enabled: false,
                aldo1_setpoint_mv: Some(3300)
            }
        );
    }

    #[test]
    fn battery_bounds() {
        for percent in [0, 100] {
            let value = read_sample(&[
                (0, Ok(8)),
                (0xa4, Ok(percent)),
                (1, Ok(0)),
                (0x90, Ok(0)),
                (0x92, Ok(0)),
            ])
            .unwrap();
            assert_eq!(value.battery_percent, Some(percent));
        }
        for percent in [101, 255] {
            assert_eq!(
                read_sample(&[(0, Ok(8)), (0xa4, Ok(percent))]),
                Err(Error::InvalidBatteryPercent(percent))
            );
        }
    }

    #[test]
    fn transport_error_keeps_context() {
        assert_eq!(
            script(&[(3, Err(Fault::Nack))], |r| ready(probe(
                &mut async |a, w, b| r(a, w, b)
            ))),
            Err(Error::Read {
                register: 3,
                source: Fault::Nack
            })
        );
        assert_eq!(
            read_sample(&[(0, Err(Fault::Nack))]),
            Err(Error::Read {
                register: 0,
                source: Fault::Nack
            })
        );
        assert_eq!(
            read_sample(&[(0, Ok(8)), (0xa4, Err(Fault::Timeout))]),
            Err(Error::Read {
                register: 0xa4,
                source: Fault::Timeout
            })
        );
    }

    #[test]
    fn sample_after_timeout() {
        script(
            &[
                (0x00, Ok(0x08)),
                (0xa4, Err(Fault::Timeout)),
                (0x00, Ok(0x08)),
                (0xa4, Ok(0x49)),
                (0x01, Ok(0x04)),
                (0x90, Ok(0x01)),
                (0x92, Ok(0x1c)),
            ],
            |r| {
                let mut read = async |a, w: &[u8], b: &mut [u8]| r(a, w, b);
                let first = ready(sample(&mut read));
                let second = ready(sample(&mut read));
                assert_eq!(
                    first,
                    Err(Error::Read {
                        register: 0xa4,
                        source: Fault::Timeout
                    })
                );
                assert_eq!(second.unwrap().battery_percent, Some(73));
            },
        );
    }

    #[test]
    fn status_masks_and_charge_codes() {
        use ChargeStage::*;
        for (code, stage) in (0xe0..=0xe7).zip([
            Trickle,
            PreCharge,
            ConstantCurrent,
            ConstantVoltage,
            Done,
            Stopped,
            Unknown(6),
            Unknown(7),
        ]) {
            let value = read_sample(&[
                (0, Ok(8)),
                (0xa4, Ok(73)),
                (1, Ok(code)),
                (0x90, Ok(0x81)),
                (0x92, Ok(0xfc)),
            ])
            .unwrap();
            assert_eq!(
                value,
                Telemetry {
                    battery_percent: Some(73),
                    charge_stage: stage,
                    aldo1_enabled: true,
                    aldo1_setpoint_mv: Some(3300)
                }
            );
        }
        for (code, mv) in [(0, Some(500)), (30, Some(3500)), (31, None)] {
            assert_eq!(
                read_sample(&[(0, Ok(0)), (1, Ok(0)), (0x90, Ok(0)), (0x92, Ok(code))])
                    .unwrap()
                    .aldo1_setpoint_mv,
                mv
            );
        }
    }
}
