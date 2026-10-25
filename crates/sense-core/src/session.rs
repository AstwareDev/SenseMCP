use crate::audio::Audio;
use crate::edit;
use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

const MAX_HISTORY: usize = 64;
/// Cap on total sample memory per session's history (~1 GiB).
const MAX_HISTORY_BYTES: usize = 1 << 30;

/// One open sound: a linear undo history of immutable snapshots (cheap to share via `Arc`).
pub struct Session {
    pub name: String,
    pub source: Option<PathBuf>,
    states: Vec<Arc<Audio>>,
    labels: Vec<String>,
    pos: usize,
    evicted: usize,
    max_bytes: usize,
}

impl Session {
    pub fn current(&self) -> Arc<Audio> {
        self.states[self.pos].clone()
    }

    pub fn history(&self) -> Vec<(usize, &str, bool)> {
        self.labels.iter().enumerate().map(|(i, l)| (i + self.evicted, l.as_str(), i == self.pos)).collect()
    }

    fn push(&mut self, a: Arc<Audio>, label: String) {
        self.states.truncate(self.pos + 1);
        self.labels.truncate(self.pos + 1);
        self.states.push(a);
        self.labels.push(label);
        // Evict oldest snapshots past the count or byte cap, but always keep the current state
        // plus one undo step.
        while self.states.len() > 2 && (self.states.len() > MAX_HISTORY || self.bytes() > self.max_bytes) {
            self.states.remove(0);
            self.labels.remove(0);
            self.evicted += 1;
        }
        self.pos = self.states.len() - 1;
    }

    /// Total sample memory held by the history snapshots.
    pub fn bytes(&self) -> usize {
        self.states.iter().map(|a| a.ch.iter().map(|c| c.len() * 4).sum::<usize>()).sum()
    }

    /// Number of oldest steps dropped to stay within the memory cap; step numbers in `history()` continue past them.
    pub fn evicted(&self) -> usize {
        self.evicted
    }

    pub fn can_undo(&self) -> bool {
        self.pos > 0
    }

    pub fn can_redo(&self) -> bool {
        self.pos + 1 < self.states.len()
    }
}

#[derive(Default)]
pub struct Store {
    sessions: HashMap<String, Session>,
    next: u32,
}

impl Store {
    pub fn add(&mut self, audio: Audio, name: String, source: Option<PathBuf>) -> String {
        self.next += 1;
        let id = format!("s{}", self.next);
        self.sessions.insert(
            id.clone(),
            Session { name, source, states: vec![Arc::new(audio)], labels: vec!["initial".into()], pos: 0, evicted: 0, max_bytes: MAX_HISTORY_BYTES },
        );
        id
    }

    pub fn open(&mut self, path: &str) -> Result<String> {
        let p = PathBuf::from(path);
        let audio = Audio::load(&p)?;
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.into());
        Ok(self.add(audio, name, Some(p)))
    }

    pub fn get(&self, id: &str) -> Result<&Session> {
        self.sessions.get(id).with_context(|| format!("no open session '{id}' (use open or new first)"))
    }

    fn get_mut(&mut self, id: &str) -> Result<&mut Session> {
        self.sessions.get_mut(id).with_context(|| format!("no open session '{id}' (use open or new first)"))
    }

    pub fn close(&mut self, id: &str) -> Result<()> {
        self.sessions.remove(id).map(|_| ()).with_context(|| format!("no open session '{id}'"))
    }

    pub fn list(&self) -> Vec<(&String, &Session)> {
        let mut v: Vec<_> = self.sessions.iter().collect();
        v.sort_by_key(|(k, _)| k.trim_start_matches('s').parse::<u32>().unwrap_or(0));
        v
    }

    /// Apply ops in order as one atomic batch: if any fails nothing changes.
    pub fn edit(&mut self, id: &str, ops: &[serde_json::Value]) -> Result<Arc<Audio>> {
        let mut cur = self.get(id)?.current();
        let mut labels = Vec::new();
        {
            let lookup = |other: &str| -> Result<Arc<Audio>> {
                if other == id {
                    bail!("cannot use a session as its own source");
                }
                Ok(self.get(other)?.current())
            };
            for (i, raw) in ops.iter().enumerate() {
                // time specs ("beat:8") are resolved against the state produced by the previous ops
                let op = crate::timespec::parse_op(&cur, raw).with_context(|| format!("op {}", i + 1))?;
                let next = edit::apply(&cur, &op, &lookup).with_context(|| format!("op {} ({})", i + 1, edit::describe(&op)))?;
                labels.push(edit::describe(&op));
                cur = Arc::new(next);
            }
        }
        let s = self.get_mut(id)?;
        s.push(cur.clone(), {
            let j = labels.join("; ");
            if j.chars().count() > 200 { format!("{} ops: {}...", labels.len(), j.chars().take(160).collect::<String>()) } else { j }
        });
        Ok(cur)
    }

    pub fn undo(&mut self, id: &str) -> Result<Arc<Audio>> {
        let s = self.get_mut(id)?;
        if !s.can_undo() {
            bail!("nothing to undo");
        }
        s.pos -= 1;
        Ok(s.current())
    }

    pub fn redo(&mut self, id: &str) -> Result<Arc<Audio>> {
        let s = self.get_mut(id)?;
        if !s.can_redo() {
            bail!("nothing to redo");
        }
        s.pos += 1;
        Ok(s.current())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store_with(frames: usize) -> (Store, String) {
        let mut st = Store::default();
        let id = st.add(Audio { rate: 1000, ch: vec![vec![0.0; frames]] }, "t".into(), None);
        (st, id)
    }

    #[test]
    fn byte_cap_evicts_but_keeps_one_undo() {
        let (mut st, id) = store_with(1000); // 4000 bytes per snapshot
        st.sessions.get_mut(&id).unwrap().max_bytes = 10_000; // room for 2 snapshots
        for _ in 0..5 {
            st.edit(&id, &[serde_json::json!({"op":"gain","db":-1.0})]).unwrap();
        }
        let s = st.get(&id).unwrap();
        assert_eq!(s.history().len(), 2);
        assert_eq!(s.evicted(), 4);
        assert_eq!(s.history()[0].0, 4); // step numbers keep counting
        assert!(s.can_undo());
        st.undo(&id).unwrap();
    }

    #[test]
    fn single_snapshot_larger_than_cap_still_undoable() {
        let (mut st, id) = store_with(1000);
        st.sessions.get_mut(&id).unwrap().max_bytes = 1;
        st.edit(&id, &[serde_json::json!({"op":"gain","db":-1.0})]).unwrap();
        assert!(st.get(&id).unwrap().can_undo());
    }
}
