//! Unicode-scalar, bounded-tail exact degeneration detection.
use super::receipt::{GuardAction, GuardCode, GuardReceipt};
pub(crate) use super::receipt::OutputChannel;
use std::collections::{HashMap, HashSet, VecDeque};

pub(crate) const TAIL: usize = 64_000;
const FLOOR: usize = 16_000;
const WORK: usize = 2_000_000;

#[derive(Default, Debug)]
pub(crate) struct Evidence { pub repeated: bool, pub start: usize, pub indeterminate: bool }

pub(crate) fn dominated(text: &str) -> Evidence {
    let chars: Vec<char> = text.chars().collect();
    evidence(&chars, false)
}

pub(crate) fn runaway(text: &str) -> Evidence {
    let chars: Vec<char> = text.chars().collect();
    evidence(&chars, true)
}

fn evidence(chars: &[char], strict: bool) -> Evidence {
    if chars.len() < 400 { return Evidence::default(); }
    let text: String = chars.iter().collect();
    let lines: Vec<_> = text.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    if strict && lines.len() >= 5 && lines.iter().copied().collect::<HashSet<_>>().len() * 2 > lines.len() {
        return Evidence::default();
    }
    let mut counts = HashMap::new();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let stripped = line.trim();
        let (count, first) = counts.entry(stripped).or_insert((0usize, offset));
        *count += 1;
        if !stripped.is_empty() && *count >= 5 && *count * stripped.chars().count() * 2 >= chars.len() {
            return Evidence { repeated: true, start: *first, indeterminate: false };
        }
        offset += line.chars().count();
    }
    let threshold = 5.max(chars.len().div_ceil(120));
    let mut windows = HashMap::new();
    for (start, window) in chars.windows(60).enumerate() {
        let (count, first) = windows.entry(window).or_insert((0usize, start));
        *count += 1;
        if *count >= threshold { return Evidence { repeated: true, start: *first, indeterminate: false }; }
    }
    periodic(chars)
}

fn periodic(chars: &[char]) -> Evidence {
    let mut work = WORK;
    let end = chars.len() - 60;
    for sample in 0..32 {
        let anchor = sample * end / 31;
        let mut matches = 0;
        for other in anchor + 1..=end {
            if work < 60 { return Evidence { indeterminate: true, ..Default::default() }; }
            work -= 60;
            if chars[anchor..anchor + 60] != chars[other..other + 60] { continue; }
            let period = other - anchor;
            let (start, stop) = expand(chars, anchor, period, &mut work);
            if stop - start >= period * 5 && (stop - start) * 2 >= chars.len() {
                return Evidence { repeated: true, start, indeterminate: false };
            }
            matches += 1;
            if matches == 8 { break; }
        }
    }
    Evidence::default()
}

fn expand(chars: &[char], anchor: usize, period: usize, work: &mut usize) -> (usize, usize) {
    let mut start = anchor;
    let mut stop = anchor + period;
    while start > 0 && *work > 0 {
        *work -= 1;
        if chars[start - 1] != chars[start + period - 1] { break; }
        start -= 1;
    }
    while stop < chars.len() && *work > 0 {
        *work -= 1;
        if chars[stop] != chars[stop - period] { break; }
        stop += 1;
    }
    (start, stop)
}

#[derive(Clone, Debug)]
pub(crate) struct OutputLoop {
    pub receipt: GuardReceipt,
    pub usage: Option<crate::usage::Usage>,
}
impl std::fmt::Display for OutputLoop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&self.receipt.message) }
}
impl std::error::Error for OutputLoop {}

pub(crate) fn is_loop(error: &anyhow::Error) -> bool { error.downcast_ref::<OutputLoop>().is_some() }

#[derive(Default)]
struct Watch {
    tail: VecDeque<char>,
    total: usize,
    total_bytes: usize,
    tail_bytes: usize,
    next: usize,
}
impl Watch {
    fn append(&mut self, scalar: char) {
        self.total += 1;
        self.total_bytes += scalar.len_utf8();
        self.tail_bytes += scalar.len_utf8();
        self.tail.push_back(scalar);
        if self.tail.len() > TAIL { self.tail_bytes -= self.tail.pop_front().expect("full tail").len_utf8(); }
    }
    fn inspect(&mut self, interrupted: bool) -> Option<usize> {
        if self.total < if interrupted { 400 } else { FLOOR } { return None; }
        let text: String = self.tail.iter().collect();
        let found = runaway(&text);
        self.next = self.total.saturating_add(self.total.min(TAIL));
        found.repeated.then(|| self.total_bytes - self.tail_bytes + self.tail.iter().take(found.start).map(|c| c.len_utf8()).sum::<usize>())
    }
}

#[derive(Default)]
pub(crate) struct AttemptOutputGuard {
    watches: [Watch; 3],
    pub detected: Option<OutputLoop>,
    pub entry: usize,
    pub visible_offset: usize,
    pub usage: Option<crate::usage::Usage>,
    active: bool,
}
impl AttemptOutputGuard {
    pub fn begin(&mut self) -> Result<(), OutputLoop> {
        self.check()?;
        self.watches = Default::default();
        self.usage = None;
        self.active = true;
        Ok(())
    }
    pub fn prepare(&mut self, entry: usize, visible_offset: usize) {
        if self.detected.is_none() {
            self.watches = Default::default(); self.usage = None; self.active = false;
            self.entry = entry; self.visible_offset = visible_offset;
        }
    }
    pub fn push(&mut self, channel: OutputChannel, text: &str) -> Result<(), OutputLoop> {
        self.check()?;
        self.active = true;
        let index = channel as usize;
        for scalar in text.chars() {
            self.watches[index].append(scalar);
            let next = self.watches[index].next.max(FLOOR);
            if self.watches[index].total >= next {
                if let Some(keep) = self.watches[index].inspect(false) { return self.stop(channel, keep); }
            }
        }
        Ok(())
    }
    pub fn finish(&mut self, interrupted: bool) -> Result<(), OutputLoop> {
        self.check()?;
        if !self.active { return Ok(()); }
        for channel in [OutputChannel::Visible, OutputChannel::Reasoning, OutputChannel::ReasoningDetails] {
            if let Some(keep) = self.watches[channel as usize].inspect(interrupted) { return self.stop(channel, keep); }
        }
        self.active = false;
        self.usage = None;
        Ok(())
    }
    fn check(&self) -> Result<(), OutputLoop> {
        self.detected.clone().map_or(Ok(()), Err)
    }
    fn stop(&mut self, channel: OutputChannel, keep: usize) -> Result<(), OutputLoop> {
        let observed = self.watches[channel as usize].total.min(u32::MAX as usize) as u32;
        let mut receipt = GuardReceipt::new(GuardCode::OutputRepetition, GuardAction::StopOutput, observed, FLOOR as u32);
        receipt.entry_index = self.entry;
        receipt.channel = Some(channel);
        receipt.replay_keep_bytes = Some(self.visible_offset + if channel == OutputChannel::Visible { keep } else { self.watches[0].total_bytes });
        let error = OutputLoop { receipt, usage: self.usage };
        self.detected = Some(error.clone());
        Err(error)
    }
    #[cfg(test)]
    pub fn retained_scalars(&self) -> usize { self.watches.iter().map(|w| w.tail.len()).sum() }
}
