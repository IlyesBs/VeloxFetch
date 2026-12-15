//! "Finish by": the user gives a download a time it must be done by, instead of a speed.
//!
//! While it runs, the app works out the speed that is enough to finish a little before that time and holds the
//! download to it (with room to spare), so the rest of the connection stays free for everything else. As soon as
//! the download would be late at the speed it really gets, the cap is lifted and it goes at full speed; when the
//! line is fast enough again, it is paced again. A deadline that has passed never slows anything.
//!
//! The pace is a cap of its own in the engine ([`downloader_core::DownloadControl::set_pace`]): the user's own
//! speed limits are never changed and still apply. Nothing happens unless the user sets a time.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use super::*;

const FINISH_BY_KEY: &str = "pace.finish_by";
/// How often the pace of each download with a time is worked out again.
const CHECK_EVERY: Duration = Duration::from_secs(2);
/// The time must be at least this far ahead when it is set...
const MIN_AHEAD_SECS: i64 = 60;
/// ... and at most this far.
const MAX_AHEAD_SECS: i64 = 30 * 24 * 3600;
/// Never paced below this: a very far time would otherwise crawl, and leave no margin for a slow hour later.
const MIN_PACE_BPS: f64 = 128.0 * 1024.0;
/// The pace is this much above what is needed, so a short slowdown never makes it late.
const HEADROOM: f64 = 1.25;
/// Checks in a row at a speed that would be late before it counts as behind (a download starting up is slow).
const BEHIND_AFTER: u8 = 3;
/// Times that passed more than this long ago are forgotten when the app starts.
const FORGET_AFTER_SECS: i64 = 7 * 24 * 3600;
const MAX_DEADLINES: usize = 500;

/// The decision for one running download.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Pace {
    pub state: PaceState,
    pub need_bps: Option<u64>,
    pub rate: Option<u64>,
    behind_checks: u8,
}

impl Default for Pace {
    fn default() -> Self {
        Self { state: PaceState::OnTrack, need_bps: None, rate: None, behind_checks: 0 }
    }
}

/// How much earlier than the time it aims to be done: a tenth of the time left, between one minute and half an hour.
fn spare(secs_left: f64) -> f64 {
    (secs_left * 0.1).clamp(60.0, 1800.0)
}

/// The pace for a running download: `secs_left` until its time, `remaining` bytes (`None`: unknown size), `speed`
/// what it really gets now (bytes/s), `prev` the last decision.
pub(super) fn plan(secs_left: f64, remaining: Option<u64>, speed: f64, prev: Pace) -> Pace {
    let Some(remaining) = remaining else {
        return Pace { state: PaceState::UnknownSize, ..Pace::default() };
    };
    if secs_left <= 0.0 {
        return Pace { state: PaceState::Late, need_bps: None, rate: None, behind_checks: 0 };
    }
    if remaining == 0 {
        return Pace { state: PaceState::OnTrack, need_bps: Some(0), rate: None, behind_checks: 0 };
    }
    let need = remaining as f64 / secs_left;
    // Behind: at the speed it really gets, it would finish after the time. A few checks in a row, so a download
    // just starting up does not count; back on track only clearly above what is needed, so it does not flap.
    let behind_checks = if speed < need * 0.95 { prev.behind_checks.saturating_add(1) } else { 0 };
    let was_behind = prev.state == PaceState::Behind;
    let behind = if was_behind { speed < need * 1.1 } else { behind_checks >= BEHIND_AFTER };
    let target = secs_left - spare(secs_left);
    let rate = if behind || target < 60.0 {
        None // late, or almost due: the whole line
    } else {
        Some(((remaining as f64 / target) * HEADROOM).max(MIN_PACE_BPS).ceil() as u64)
    };
    Pace { state: if behind { PaceState::Behind } else { PaceState::OnTrack }, need_bps: Some(need.ceil() as u64), rate, behind_checks }
}

/// The deadlines, and the last decision for each running download.
#[derive(Default)]
pub(super) struct Deadlines {
    by: BTreeMap<i64, i64>,
    live: HashMap<i64, Pace>,
    checked: Option<Instant>,
}

pub(super) fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

impl Deadlines {
    /// From the saved setting; times long past are dropped.
    pub(super) fn load(saved: Option<&str>) -> Self {
        let mut by: BTreeMap<i64, i64> = saved.and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
        let oldest = now_secs() - FORGET_AFTER_SECS;
        by.retain(|_, at| *at > oldest);
        Self { by, ..Self::default() }
    }

    fn json(&self) -> String {
        serde_json::to_string(&self.by).unwrap_or_else(|_| "{}".into())
    }
}

impl DownloadManager {
    fn deadlines(&self) -> std::sync::MutexGuard<'_, Deadlines> {
        self.inner.deadlines.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Give a download a time it must be done by (`at`, seconds since 1970), or take it away (`None`).
    pub async fn set_finish_by(&self, req: SetFinishBy) -> Result<DownloadDto, ManagerError> {
        let rec = self.load(req.id).await?;
        if matches!(rec.status, DownloadStatus::Completed | DownloadStatus::Cancelled) {
            return Err(ManagerError::InvalidState { action: "set a time for", status: rec.status });
        }
        if let Some(at) = req.at {
            let now = now_secs();
            if at < now + MIN_AHEAD_SECS {
                return Err(ManagerError::invalid("pick a time at least a minute from now"));
            }
            if at > now + MAX_AHEAD_SECS {
                return Err(ManagerError::invalid("pick a time within the next 30 days"));
            }
        }
        let json = {
            let mut d = self.deadlines();
            match req.at {
                Some(at) => {
                    if !d.by.contains_key(&req.id) && d.by.len() >= MAX_DEADLINES {
                        return Err(ManagerError::invalid("too many downloads have a time: take one away first"));
                    }
                    d.by.insert(req.id, at);
                }
                None => {
                    d.by.remove(&req.id);
                }
            }
            d.live.remove(&req.id);
            d.checked = None; // worked out at the next tick, not in two seconds
            d.json()
        };
        if req.at.is_none() {
            if let Some((control, _)) = self.active_handle(req.id) {
                control.set_pace(None);
            }
        }
        self.put_setting(FINISH_BY_KEY, json).await?;
        let dto = self.dto_for(req.id).await?;
        self.emit(ManagerEvent::Updated { download: dto.clone() });
        Ok(dto)
    }

    /// The saved times, read when the app starts.
    pub(super) fn load_deadlines(store: &SqliteStore) -> Deadlines {
        Deadlines::load(store.get_setting(FINISH_BY_KEY).ok().flatten().as_deref())
    }

    /// A removed download keeps no time.
    pub(super) async fn forget_finish_by(&self, id: i64) {
        let json = {
            let mut d = self.deadlines();
            d.live.remove(&id);
            if d.by.remove(&id).is_none() {
                return;
            }
            d.json()
        };
        if let Err(e) = self.put_setting(FINISH_BY_KEY, json).await {
            tracing::warn!(error = %e, "could not forget a download's finish time");
        }
    }

    /// Work out the pace of every running download with a time (at most every [`CHECK_EVERY`]), from the progress
    /// tick: `(id, downloaded, total, speed)` of each running download. Returns the downloads whose state changed,
    /// so their cards are told.
    pub(super) fn pace_deadlines(&self, running: &[(i64, u64, Option<u64>, u64)]) -> Vec<i64> {
        let mut changed = Vec::new();
        let decisions: Vec<(i64, Option<u64>)> = {
            let mut d = self.deadlines();
            if d.by.is_empty() {
                d.live.clear();
                return changed;
            }
            if d.checked.is_some_and(|t| t.elapsed() < CHECK_EVERY) {
                return changed;
            }
            d.checked = Some(Instant::now());
            let now = now_secs();
            let mut out = Vec::new();
            let live_ids: Vec<i64> = running.iter().map(|r| r.0).collect();
            d.live.retain(|id, _| live_ids.contains(id));
            for &(id, downloaded, total, speed) in running {
                let Some(&at) = d.by.get(&id) else { continue };
                let prev = d.live.get(&id).copied().unwrap_or_default();
                let next = plan((at - now) as f64, total.map(|t| t.saturating_sub(downloaded)), speed as f64, prev);
                if next.state != prev.state || next.rate.is_some() != prev.rate.is_some() || !d.live.contains_key(&id) {
                    changed.push(id);
                }
                d.live.insert(id, next);
                out.push((id, next.rate));
            }
            out
        };
        for (id, rate) in decisions {
            if let Some((control, _)) = self.active_handle(id) {
                control.set_pace(rate);
            }
        }
        changed
    }

    /// What the card says about a download's time (`None`: it has none, or it is done or cancelled).
    pub(super) fn finish_by_of(&self, rec: &DownloadRecord, running: bool, downloaded: u64, total: Option<u64>) -> Option<FinishByDto> {
        if matches!(rec.status, DownloadStatus::Completed | DownloadStatus::Cancelled) {
            return None;
        }
        let id = rec.id?;
        let d = self.deadlines();
        let at = *d.by.get(&id)?;
        let secs_left = at - now_secs();
        let remaining = total.map(|t| t.saturating_sub(downloaded));
        let need = || match remaining {
            Some(r) if secs_left > 0 => Some((r as f64 / secs_left as f64).ceil() as u64),
            _ => None,
        };
        let live = d.live.get(&id).filter(|_| running);
        Some(match live {
            Some(p) => FinishByDto { at, state: p.state, need_bps: p.need_bps.or_else(need), pace_bps: p.rate },
            None => FinishByDto {
                at,
                state: if secs_left <= 0 {
                    PaceState::Late
                } else if running && remaining.is_none() {
                    PaceState::UnknownSize
                } else if running {
                    PaceState::OnTrack // the first check comes with the next tick
                } else {
                    PaceState::Waiting
                },
                need_bps: need(),
                pace_bps: None,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1024 * 1024;

    fn run(secs_left: f64, remaining: u64, speed: f64, checks: usize) -> Pace {
        (0..checks).fold(Pace::default(), |p, _| plan(secs_left, Some(remaining), speed, p))
    }

    #[test]
    fn with_time_to_spare_it_is_held_to_a_bit_more_than_it_needs() {
        // 1 GiB in two hours: 0.14 MiB/s needed; it aims 12 minutes early, with a quarter more.
        let p = run(7200.0, 1024 * MB, 20.0 * MB as f64, 1);
        assert_eq!(p.state, PaceState::OnTrack);
        let rate = p.rate.unwrap() as f64;
        let need = p.need_bps.unwrap() as f64;
        assert!(rate > need * HEADROOM && rate < need * 1.6, "rate {rate} need {need}");
    }

    #[test]
    fn a_far_time_never_crawls() {
        let p = run(20.0 * 24.0 * 3600.0, 10 * MB, 5.0 * MB as f64, 1);
        assert_eq!(p.rate, Some(MIN_PACE_BPS as u64));
    }

    #[test]
    fn too_slow_for_a_few_checks_means_full_speed_and_back_only_clearly_above() {
        let (left, rem) = (3600.0, 3600 * MB); // needs 1 MiB/s
        let slow = 0.5 * MB as f64;
        let p1 = plan(left, Some(rem), slow, Pace::default());
        assert_eq!(p1.state, PaceState::OnTrack, "one slow check is a download starting up");
        let p3 = (1..BEHIND_AFTER).fold(p1, |p, _| plan(left, Some(rem), slow, p));
        assert_eq!((p3.state, p3.rate), (PaceState::Behind, None), "behind: nothing held back");
        let just = plan(left, Some(rem), 1.05 * MB as f64, p3);
        assert_eq!(just.state, PaceState::Behind, "just enough is not yet back on track");
        let back = plan(left, Some(rem), 1.2 * MB as f64, just);
        assert_eq!(back.state, PaceState::OnTrack);
        assert!(back.rate.is_some(), "paced again");
    }

    #[test]
    fn a_passed_time_an_unknown_size_and_the_last_minute_never_hold_back() {
        assert_eq!(plan(-5.0, Some(MB), 0.0, Pace::default()).state, PaceState::Late);
        assert_eq!(plan(-5.0, Some(MB), 0.0, Pace::default()).rate, None);
        let u = plan(3600.0, None, 0.0, Pace::default());
        assert_eq!((u.state, u.rate), (PaceState::UnknownSize, None));
        assert_eq!(plan(100.0, Some(MB), 10.0 * MB as f64, Pace::default()).rate, None, "almost due: the whole line");
        assert_eq!(plan(3600.0, Some(0), 0.0, Pace::default()).rate, None, "nothing left");
    }

    #[test]
    fn the_pace_is_never_below_what_is_needed() {
        for left in [200.0, 900.0, 3600.0, 86_400.0] {
            for rem in [MB, 100 * MB, 50_000 * MB] {
                let p = plan(left, Some(rem), f64::MAX, Pace::default());
                if let Some(rate) = p.rate {
                    assert!(rate as f64 >= rem as f64 / left, "{left} {rem}");
                }
            }
        }
    }

    #[test]
    fn saved_times_long_past_are_forgotten() {
        let now = now_secs();
        let saved = format!(r#"{{"1":{},"2":{},"3":{}}}"#, now + 600, now - 3600, now - FORGET_AFTER_SECS - 10);
        let d = Deadlines::load(Some(&saved));
        assert_eq!(d.by.keys().copied().collect::<Vec<_>>(), vec![1, 2]);
        assert!(Deadlines::load(Some("not json")).by.is_empty());
        assert!(Deadlines::load(None).by.is_empty());
    }
}
