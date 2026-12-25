//! Frontlight, dimmed by PWM.

use core::sync::atomic::Ordering;

use esp_hal::gpio::DriveMode;
use esp_hal::ledc::channel::{self, ChannelHW, ChannelIFace};
use esp_hal::ledc::timer::{self, TimerIFace};
use esp_hal::ledc::{LSGlobalClkSource, Ledc, LowSpeed};
use esp_hal::peripherals::{GPIO8, LEDC};
use esp_hal::rtc_cntl::WakeLock;
use esp_hal::time::Rate;
use static_cell::StaticCell;

use super::charger::LIT;

pub const MAX_LEVEL: u8 = 10;

/// Duty of each level out of 1023. The eye sees equal steps as equal ratios.
const DUTY: [u16; MAX_LEVEL as usize + 1] = [0, 8, 14, 25, 44, 76, 128, 215, 362, 608, 1023];

pub struct Light {
    channel: channel::Channel<'static, LowSpeed>,
    level: u8,
    /// Sleep stops the clock of the PWM.
    awake: Option<WakeLock>,
}

impl Light {
    pub fn new(ledc: LEDC<'static>, pin: GPIO8<'static>) -> Self {
        static TIMER: StaticCell<timer::Timer<'static, LowSpeed>> = StaticCell::new();
        let mut ledc = Ledc::new(ledc);
        ledc.set_global_slow_clock(LSGlobalClkSource::APBClk);
        let timer = TIMER.init(ledc.timer(timer::Number::Timer0));
        let mut channel = ledc.channel(channel::Number::Channel0, pin);
        let result = timer
            .configure(timer::config::Config {
                duty: timer::config::Duty::Duty10Bit,
                clock_source: timer::LSClockSource::APBClk,
                frequency: Rate::from_khz(10),
            })
            .map_err(|e| log::error!("[light] timer: {e:?}"))
            .and_then(|()| {
                channel
                    .configure(channel::config::Config {
                        timer,
                        duty_pct: 0,
                        drive_mode: DriveMode::PushPull,
                    })
                    .map_err(|e| log::error!("[light] channel: {e:?}"))
            });
        if result.is_ok() {
            log::debug!("[light] ready");
        }
        Self { channel, level: 0, awake: None }
    }

    pub fn level(&self) -> u8 {
        self.level
    }

    /// 0 is off.
    pub fn set(&mut self, level: u8) {
        self.level = level.min(MAX_LEVEL);
        self.channel.set_duty_hw(DUTY[usize::from(self.level)].into());
        LIT.store(self.level > 0, Ordering::Relaxed);
        if self.level == 0 {
            self.awake = None;
        } else if self.awake.is_none() {
            self.awake = Some(WakeLock::new());
        }
    }
}
