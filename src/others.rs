use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use crossbeam_channel::{Receiver, TryRecvError};

use crate::matcher::{Query, search};
use crate::reader::ReaderConfig;
use crate::scene::List;
#[cfg(feature = "x11")]
use crate::windows::{Other, OtherEvent, read_others};

#[cfg(not(feature = "x11"))]
pub struct Other {
    pub id: u32,
    pub name: String,
    pub lines: Vec<crate::Line>,
}

#[cfg(not(feature = "x11"))]
#[allow(dead_code)]
pub enum OtherEvent {
    Total(usize),
    Window(Other),
    Read,
    NoCompositor,
}

#[derive(Default)]
#[cfg_attr(not(feature = "x11"), allow(dead_code))]
pub struct Others {
    pub shown: bool,
    events: Option<Receiver<OtherEvent>>,
    windows: Vec<Other>,
    total: Option<usize>,
    read: usize,
    finished: bool,
    problem: Option<&'static str>,
    pub chosen: Option<u32>,
}

#[cfg_attr(not(feature = "x11"), allow(dead_code))]
impl Others {
    pub fn is_reading(&self) -> bool {
        self.events.is_some() && !self.finished
    }

    fn matching(&self, query: &Query) -> Vec<(&Other, usize)> {
        let count = |w: &Other| search(&w.lines, query).iter().filter(|h| !h.found.near).count();
        self.windows.iter().map(|w| (w, count(w))).filter(|(_, n)| *n > 0).collect()
    }

    fn status(&self, blank: bool, any: bool) -> Option<String> {
        if let Some(problem) = self.problem {
            return Some(problem.into());
        }
        if !self.finished {
            let far = self.total.map(|t| format!("  {}/{t}", self.read)).unwrap_or_default();
            return Some(format!("reading other windows{far}"));
        }
        match self.windows.len() {
            0 => Some("no other windows".into()),
            _ if any => None,
            1 if blank => Some("type to search 1 other window".into()),
            n if blank => Some(format!("type to search {n} other windows")),
            _ => Some("not in the other windows".into()),
        }
    }

    pub fn list(&mut self, query: &Query, blank: bool) -> List {
        let found = self.matching(query);
        let chosen = found.iter().position(|(w, _)| Some(w.id) == self.chosen).unwrap_or(0);
        let id = found.get(chosen).map(|(w, _)| w.id);
        let status = self.status(blank, !found.is_empty());
        let rows = found.iter().map(|(w, n)| (w.name.clone(), *n)).collect();
        self.chosen = id;
        List { rows, chosen, status }
    }

    pub fn choose(&mut self, query: &Query, back: bool) {
        let ids: Vec<u32> = self.matching(query).iter().map(|(w, _)| w.id).collect();
        let Some(at) = ids.iter().position(|id| Some(*id) == self.chosen) else {
            return;
        };
        let step = if back { ids.len() - 1 } else { 1 };
        self.chosen = Some(ids[(at + step) % ids.len()]);
    }

    pub fn drain(&mut self) -> bool {
        let Some(events) = self.events.as_ref().filter(|_| !self.finished) else {
            return false;
        };
        let mut changed = false;
        loop {
            match events.try_recv() {
                Ok(OtherEvent::Total(total)) => self.total = Some(total),
                Ok(OtherEvent::Window(window)) => self.windows.push(window),
                Ok(OtherEvent::Read) => self.read += 1,
                Ok(OtherEvent::NoCompositor) => {
                    self.problem = Some("searching other windows needs a compositor, such as picom");
                }
                Err(TryRecvError::Disconnected) => {
                    self.finished = true;
                    if self.problem.is_none() && self.total.is_none_or(|t| t > self.windows.len()) {
                        let some = !self.windows.is_empty();
                        self.problem = Some(if some {
                            "some windows could not be read"
                        } else {
                            "the other windows could not be read"
                        });
                    }
                    return true;
                }
                Err(TryRecvError::Empty) => return changed,
            }
            changed = true;
        }
    }

    #[cfg(feature = "x11")]
    pub fn start(&mut self, own: u32, cfg: &ReaderConfig, stop: &Arc<AtomicBool>) {
        if self.shown && self.events.is_none() {
            self.events = Some(read_others(own, cfg.clone(), stop.clone()));
        }
    }

    #[cfg(not(feature = "x11"))]
    pub fn start(&mut self, _own: u32, _cfg: &ReaderConfig, _stop: &Arc<AtomicBool>) {}

    pub fn wait(&self, deadline: Instant) {
        while self.events.as_ref().is_some_and(|e| e.recv_deadline(deadline).is_ok()) {}
    }
}
