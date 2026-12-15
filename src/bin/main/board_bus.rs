use core::ops::AsyncFnMut;
use embedded_hal_async::i2c::{ErrorType, I2c, Operation};

const TOUCH_ADDRESS: u8 = 0x5A;
const REPORT_REGISTER: [u8; 2] = [0xD0, 0];
const REPORT_ACK: [u8; 3] = [0xD0, 0, 0xAB];
const WAVESHARE_REPORT_LEN: usize = 10;
const DRIVER_REPORT_LEN: usize = 15;

pub struct BoardBus<T, D>(pub T, pub D);

impl<T: I2c, D> ErrorType for BoardBus<T, D> {
    type Error = T::Error;
}

impl<T: I2c, D: AsyncFnMut()> I2c for BoardBus<T, D> {
    async fn read(&mut self, address: u8, read: &mut [u8]) -> Result<(), Self::Error> {
        self.0.read(address, read).await
    }

    async fn write(&mut self, address: u8, write: &[u8]) -> Result<(), Self::Error> {
        if address == TOUCH_ADDRESS && write == REPORT_ACK {
            // Waveshare reads this register without writing an ACK back to it.
            return Ok(());
        }
        self.0.write(address, write).await
    }

    async fn write_read(
        &mut self,
        address: u8,
        write: &[u8],
        read: &mut [u8],
    ) -> Result<(), Self::Error> {
        if address != TOUCH_ADDRESS || write != REPORT_REGISTER || read.len() != DRIVER_REPORT_LEN {
            return self.0.write_read(address, write, read).await;
        }
        self.0.write(address, write).await?;
        (self.1)().await;
        self.0
            .read(address, &mut read[..WAVESHARE_REPORT_LEN])
            .await?;
        // The decoder expects a 15-byte buffer even for this single-contact report.
        read[WAVESHARE_REPORT_LEN..].fill(0);
        Ok(())
    }

    async fn transaction(
        &mut self,
        address: u8,
        operations: &mut [Operation<'_>],
    ) -> Result<(), Self::Error> {
        self.0.transaction(address, operations).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::future::Future;
    use core::task::{Context, Poll, Waker};
    use embedded_hal_async::i2c::ErrorKind;

    const FRAME: [u8; 15] = [6, 20, 21, 0, 30, 1, 0xAB, 0, 0, 0, 0, 0, 0, 0, 0];

    async fn respond(read: &mut [u8]) -> Result<(), ErrorKind> {
        read.copy_from_slice(&FRAME[..read.len()]);
        Ok(())
    }

    struct Bus(Result<(), ErrorKind>);

    impl ErrorType for Bus {
        type Error = ErrorKind;
    }

    impl I2c for Bus {
        async fn write_read(
            &mut self,
            _address: u8,
            _write: &[u8],
            read: &mut [u8],
        ) -> Result<(), Self::Error> {
            self.0?;
            respond(read).await
        }

        async fn transaction(
            &mut self,
            _address: u8,
            _operations: &mut [Operation<'_>],
        ) -> Result<(), Self::Error> {
            panic!("the probe must forward write_read directly")
        }
    }

    fn run<F: Future>(future: F) -> F::Output {
        match core::pin::pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(value) => value,
            Poll::Pending => panic!("the fake bus does not suspend"),
        }
    }

    use core::cell::RefCell;

    struct Recorded<'a>(&'a RefCell<Vec<&'static str>>, Option<&'static str>);

    impl ErrorType for Recorded<'_> {
        type Error = ErrorKind;
    }

    impl I2c for Recorded<'_> {
        async fn write(&mut self, address: u8, bytes: &[u8]) -> Result<(), ErrorKind> {
            if address == 0x5A && bytes == [0xD0, 0] {
                self.0.borrow_mut().push("select");
                if self.1 == Some("select") {
                    return Err(ErrorKind::Bus);
                }
            } else {
                assert!(
                    (address, bytes) == (0x34, &[0xD0, 0, 0xAB][..])
                        || (address, bytes) == (0x5A, &[0xD2, 0, 0xAB][..])
                );
                self.0.borrow_mut().push("passthrough");
            }
            Ok(())
        }
        async fn read(&mut self, address: u8, bytes: &mut [u8]) -> Result<(), ErrorKind> {
            assert_eq!((address, bytes.len()), (0x5A, 10));
            self.0.borrow_mut().push("read");
            if self.1 == Some("read") {
                return Err(ErrorKind::Bus);
            }
            respond(bytes).await
        }
        async fn transaction(&mut self, _: u8, _: &mut [Operation<'_>]) -> Result<(), ErrorKind> {
            panic!("unexpected combined transaction")
        }
    }

    #[test]
    fn waveshare_report_uses_split_read_without_ack_write() {
        let calls = RefCell::new(Vec::new());
        let mut bus = BoardBus(Recorded(&calls, None), async || {
            calls.borrow_mut().push("wait")
        });
        let mut read = [0xFF; 15];
        run(bus.write_read(0x5A, &[0xD0, 0], &mut read)).unwrap();
        run(bus.write(0x5A, &[0xD0, 0, 0xAB])).unwrap();
        assert_eq!(*calls.borrow(), ["select", "wait", "read"]);
        assert_eq!(&read[..10], &FRAME[..10]);
        assert_eq!(&read[10..], &[0; 5]);
        run(bus.write(0x34, &[0xD0, 0, 0xAB])).unwrap();
        run(bus.write(0x5A, &[0xD2, 0, 0xAB])).unwrap();
        assert_eq!(&calls.borrow()[3..], ["passthrough", "passthrough"]);
    }

    #[test]
    fn split_read_propagates_failures() {
        for (failure, expected) in [("select", &"select"), ("read", &"read")] {
            let calls = RefCell::new(Vec::new());
            let mut bus = BoardBus(Recorded(&calls, Some(failure)), async || {
                calls.borrow_mut().push("wait")
            });
            assert_eq!(
                run(bus.write_read(0x5A, &[0xD0, 0], &mut [0; 15])),
                Err(ErrorKind::Bus)
            );
            assert_eq!(calls.borrow().last(), Some(expected));
        }
    }

    #[test]
    fn forwards_other_reads_and_propagates_bus_errors() {
        let mut bus = BoardBus(Bus(Ok(())), async || panic!("unexpected delay"));
        let mut read = [0; 15];
        assert_eq!(run(bus.write_read(0x5A, &[0xD1, 0], &mut read)), Ok(()));
        assert_eq!(run(bus.write_read(0x34, &[0xD0, 0], &mut read)), Ok(()));
        assert_eq!(
            run(bus.write_read(0x5A, &[0xD0, 0], &mut read[..10])),
            Ok(())
        );
        let mut bus = BoardBus(Bus(Err(ErrorKind::Bus)), async || {});
        assert_eq!(
            run(bus.write_read(0x5A, &[0xD2, 0], &mut read)),
            Err(ErrorKind::Bus)
        );
    }
}
