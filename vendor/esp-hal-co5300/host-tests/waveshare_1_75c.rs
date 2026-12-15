// Compile the production driver without the esp-hal transport or an Xtensa target.
#![allow(dead_code)]

#[path = "../src/driver.rs"]
mod driver;
#[path = "../src/registers.rs"]
mod registers;

use driver::{Config, Driver, Interface};
use std::convert::Infallible;

#[derive(Debug, PartialEq, Eq)]
enum Event {
    Reset(bool),
    DelayMs(u32),
    Command(u8, Vec<u8>),
    Pixels(u8, Vec<u8>),
}

#[derive(Default)]
struct RecordingTransport(Vec<Event>);

impl Interface for RecordingTransport {
    type Error = Infallible;

    fn write(&mut self, register: u8, data: &[u8], quad: bool) -> Result<(), Self::Error> {
        self.0.push(if quad {
            Event::Pixels(register, data.to_vec())
        } else {
            Event::Command(register, data.to_vec())
        });
        Ok(())
    }

    fn read(&mut self, _: u8, _: &mut [u8]) -> Result<(), Self::Error> {
        panic!("unexpected register read")
    }

    fn reset(&mut self, high: bool) {
        self.0.push(Event::Reset(high));
    }

    fn delay_ms(&mut self, ms: u32) {
        self.0.push(Event::DelayMs(ms));
    }
}

fn command(register: u8, data: &[u8]) -> Event {
    Event::Command(register, data.to_vec())
}

#[test]
fn init_matches_waveshare_1_75c_bsp() {
    let mut display =
        Driver::with_interface(RecordingTransport::default(), Config::default()).unwrap();
    display.init().unwrap();
    // Espressif's panel init preamble followed by the Waveshare 1.75C lcd_init_cmds.
    assert_eq!(
        display.into_interface().0,
        [
            Event::Reset(false),
            Event::DelayMs(10),
            Event::Reset(true),
            Event::DelayMs(150),
            command(0x36, &[0x00]),
            command(0x3a, &[0x55]),
            command(0xfe, &[0x20]),
            command(0x19, &[0x10]),
            command(0x1c, &[0xa0]),
            command(0xfe, &[0x00]),
            command(0xc4, &[0x80]),
            command(0x3a, &[0x55]),
            command(0x35, &[0x00]),
            command(0x53, &[0x20]),
            command(0x51, &[0xff]),
            command(0x63, &[0xff]),
            command(0x2a, &[0x00, 0x06, 0x01, 0xd7]),
            command(0x2b, &[0x00, 0x00, 0x01, 0xd1]),
            Event::DelayMs(600),
            command(0x11, &[]),
            Event::DelayMs(600),
            command(0x29, &[]),
        ]
    );
}

#[test]
fn write_pixels_offsets_columns_only_and_sends_rgb565_msb_first() {
    let mut display =
        Driver::with_interface(RecordingTransport::default(), Config::default()).unwrap();
    display.init().unwrap();
    display
        .write_pixels(464, 6, 2, 2, [0xf800, 0x07e0, 0x001f, 0xffff])
        .unwrap();
    assert_eq!(
        display.into_interface().0.last_chunk::<3>().unwrap(),
        &[
            command(0x2a, &[0x01, 0xd6, 0x01, 0xd7]),
            command(0x2b, &[0x00, 0x06, 0x00, 0x07]),
            Event::Pixels(0x2c, vec![0xf8, 0x00, 0x07, 0xe0, 0x00, 0x1f, 0xff, 0xff]),
        ]
    );
}

#[test]
fn write_pixels_streams_full_frame_with_ramwrc() {
    let mut display =
        Driver::with_interface(RecordingTransport::default(), Config::default()).unwrap();
    display.init().unwrap();
    let (width, height) = display.dimensions();
    // The pattern wraps at a prime, so it is distinct at every fragment start.
    let pixels = (0..usize::from(width) * usize::from(height)).map(|i| (i % 65_521) as u16);
    let expected: Vec<u8> = pixels.clone().flat_map(u16::to_be_bytes).collect();
    display.write_pixels(0, 0, width, height, pixels).unwrap();

    let fragments: Vec<_> = display
        .into_interface()
        .0
        .into_iter()
        .filter_map(|event| match event {
            Event::Pixels(register, data) => Some((register, data)),
            _ => None,
        })
        .collect();
    assert_eq!(fragments.len(), 107);
    assert_eq!(
        fragments.iter().map(|(_, data)| data.len()).sum::<usize>(),
        434_312
    );
    assert_eq!(fragments.last().unwrap().1.len(), 136);
    for (index, ((register, data), expected)) in
        fragments.iter().zip(expected.chunks(4096)).enumerate()
    {
        assert_eq!(
            *register,
            if index == 0 { 0x2c } else { 0x3c },
            "fragment {index}"
        );
        assert!(data == expected, "RGB565 bytes differ in fragment {index}");
    }
}
