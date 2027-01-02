//! One app-owned event history, shared by every presentation and host relay.
//! Ported from IslandEvents/QuotaAlerts/ResetCreditGrants; UI preferences consume
//! then suppress facts rather than keeping another independent diff history.
use super::*;

mod hook_reviews;
mod sign_ins;
mod standard;
pub use standard::{MessagePhase, SessionAction, StandardEvent};

#[derive(Clone)]
struct Observation {
    at: i64,
    used: f64,
    reset: Option<i64>,
    critical: bool,
    exhausted: bool,
    at_risk: bool,
    warned: Option<i64>,
}
struct Credits {
    at: i64,
    count: u64,
    ids: Option<HashSet<String>>,
}
/// Whether a provider's account reading says its agent signed out, and when
/// that was last told.
struct SignIn {
    out: bool,
    told: Option<i64>,
}
struct SessionChange<'a> {
    at: i64,
    key: String,
    session: &'a Value,
    outcome: &'a str,
    alert: Option<&'a Value>,
}

pub(super) struct Tracker {
    standard: Option<standard::Sink>,
    pending: Vec<Value>,
    started: i64,
    seen: HashMap<String, i64>,
    quotas: HashMap<String, Observation>,
    credits: HashMap<String, Credits>,
    sign_ins: HashMap<String, SignIn>,
    /// When each agent's waiting hooks were last told.
    reviews: HashMap<String, i64>,
    revision: u64,
    events: VecDeque<Value>,
    workbuddy_probe: Value,
}
fn date(value: &Value) -> Option<i64> {
    value.as_str().and_then(metering::date_ms)
}
impl Tracker {
    pub fn new() -> Self {
        Self {
            standard: None,
            pending: Vec::new(),
            started: Utc::now().timestamp_millis(),
            seen: HashMap::new(),
            quotas: HashMap::new(),
            credits: HashMap::new(),
            sign_ins: HashMap::new(),
            reviews: HashMap::new(),
            revision: 0,
            events: VecDeque::new(),
            workbuddy_probe: Value::Null,
        }
    }
    fn push(&mut self, key: &str, mut event: Value) {
        if let Some(sink) = &self.standard {
            standard::quota(sink, key, &event);
        }
        self.revision = self.revision.wrapping_add(1);
        event["id"] = json!(format!(
            "event:{}:{}",
            self.revision,
            metering::event_key(key)
        ));
        if self.events.iter().filter(|event| !pending_workbuddy_reply(event) && !workbuddy_question(event)).count() >= 32 {
            if let Some(index) = self.events.iter().position(|event| !pending_workbuddy_reply(event) && !workbuddy_question(event)) {
                self.events.remove(index);
            }
        }
        self.events.push_back(event);
    }
    pub fn tracked_workbuddy_questions(&self) -> HashSet<String> {
        self.events.iter().filter(|event| workbuddy_question(event))
            .filter_map(|event| event["sessionId"].as_str().map(str::to_owned)).collect()
    }
    pub fn workbuddy_questions(&mut self, questions: crate::clients::workbuddy::WorkBuddyQuestions, now: i64) {
        let before = self.events.len();
        self.events.retain(|event| {
            !workbuddy_question(event) || !questions.answered.iter().any(|(session, call)| {
                event["sessionId"].as_str() == Some(session) && event["turnId"].as_str() == Some(call)
            })
        });
        if self.events.len() != before {
            self.revision = self.revision.wrapping_add(1);
        }
        for (session, title, call) in questions.waiting {
            if !self.events.iter().any(|event| {
                workbuddy_question(event) && event["sessionId"].as_str() == Some(&session)
                    && event["turnId"].as_str() == Some(&call)
            }) {
                self.push(&format!("workbuddy:question:{session}:{call}"),
                    json!({"kind":"task-permission","source":"workbuddy","islandAlert":true,
                           "at":iso(now),"title":title,"sessionId":session,"turnId":call,
                           "message":"WorkBuddy 正在等待你的回答。"}));
            }
        }
    }
    pub fn update(
        &mut self,
        sessions: &[Value],
        quotas: &[Value],
        accounts: &[Value],
        providers: &[Value],
        now: i64,
    ) -> Value {
        self.sign_ins(providers, now);
        self.hook_reviews(providers, now);
        self.seen.retain(|_, at| *at >= now - 31 * 86_400_000);
        let mut changes = Vec::new();
        let pending = std::mem::take(&mut self.pending);
        // Only project turns of visible top-level sessions. An earlier
        // turn has no alert card. For the last one keep the full HUD row,
        // including its navigation target and the child-work overlay.
        let committed = pending.iter().filter_map(|row| {
            let visible = sessions.iter().find(|s| {
                s["source"] == row["source"] && s["id"] == row["id"] && !s["parentId"].is_string()
            })?;
            let facts = &row["liveFacts"];
            let current = &visible["liveFacts"];
            let latest = current["turnId"] == facts["turnId"];
            if latest
                && !row["source"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("custom-"))
                && facts["outcome"].is_string()
                && facts["outcome"] != current["outcome"]
            {
                return None;
            }
            Some((row, latest.then_some(visible)))
        });
        for (session, alert) in committed.chain(sessions.iter().map(|s| (s, Some(s)))) {
            if session["parentId"].is_string() {
                continue;
            }
            let (Some(source), Some(id)) = (session["source"].as_str(), session["id"].as_str())
            else {
                continue;
            };
            let facts = &session["liveFacts"];
            let turn = facts["turnId"].as_str();
            if self.standard.is_some() {
                if let Some(at) = date(&facts["createdAt"]) {
                    changes.push(SessionChange {
                        at,
                        key: format!("created:{source}:{id}"),
                        session,
                        outcome: "created",
                        alert: None,
                    });
                }
                if let Some(at) = date(&facts["compactedAt"]) {
                    changes.push(SessionChange {
                        at,
                        key: format!("compact:{source}:{id}:{at}"),
                        session,
                        outcome: "compacted",
                        alert: None,
                    });
                }
                if let Some(at) = date(&facts["attention"]["at"]).filter(|_| {
                    session["state"] == "waiting"
                        && facts["requests"].as_array().is_none_or(Vec::is_empty)
                }) {
                    changes.push(SessionChange {
                        at,
                        key: format!("waiting:{source}:{id}:{at}"),
                        session,
                        outcome: "waiting",
                        alert: None,
                    });
                }
                if let Some(at) = date(&facts["turnStartedAt"]) {
                    // A client can log several turns in a single millisecond.
                    changes.push(SessionChange {
                        at,
                        key: format!("start:{source}:{id}:{at}:{}", turn.unwrap_or_default()),
                        session,
                        outcome: "started",
                        alert: None,
                    });
                }
            }
            let (Some(outcome), Some(at)) = (facts["outcome"].as_str(), date(&facts["endedAt"]))
            else {
                continue;
            };
            if !(matches!(outcome, "completed" | "failed" | "limited" | "closed")
                || outcome == "interrupted" && self.standard.is_some())
            {
                continue;
            }
            let key = match (outcome, turn) {
                ("completed", Some(turn)) => format!("{source}:{id}:{turn}"),
                ("completed", None) if !source.starts_with("custom-") => continue,
                (_, Some(turn)) => format!("{source}:{id}:{turn}:{outcome}"),
                (_, None) => format!("{source}:{id}:{at}:{outcome}"),
            };
            changes.push(SessionChange {
                at,
                key,
                session,
                outcome,
                alert,
            });
        }
        // A short turn may first appear with both timestamps equal.
        changes.sort_by_key(|change| change.at);
        for SessionChange {
            at,
            key,
            session,
            outcome,
            alert,
        } in changes
        {
            if at <= self.started || at > now || self.seen.insert(key.clone(), at).is_some() {
                continue;
            }
            if let Some(sink) = &self.standard {
                standard::session(sink, &key, at, session, outcome);
            }
            let Some(session) = alert else { continue };
            if outcome == "interrupted" {
                continue;
            }
            self.push(&key,json!({"kind":"completion","at":iso(at),"startedAt":session["liveFacts"]["turnStartedAt"],"source":session["source"],"sessionId":session["id"],"turnId":session["liveFacts"]["turnId"],"outcome":session["liveFacts"]["outcome"],"limitedUntil":session["liveFacts"]["limitedUntil"],"title":session["title"],"model":session["model"],"message":session["liveFacts"]["message"],"navigationTarget":session["navigationTarget"],"cwd":session["cwd"],"logPath":session["logPath"]}));
        }
        let ids = quotas
            .iter()
            .filter_map(|q| q["id"].as_str())
            .collect::<HashSet<_>>();
        self.quotas.retain(|id, _| ids.contains(id.as_str()));
        for quota in quotas {
            let Some(id) = quota["id"].as_str() else {
                continue;
            };
            let Some(at) = date(&quota["observedAt"]) else {
                continue;
            };
            let old = self.quotas.get(id).cloned();
            if at > now
                || now.saturating_sub(at) > 1_800_000
                || old.as_ref().is_some_and(|old| at <= old.at)
                || quota["status"] == "stale"
            {
                continue;
            }
            let Some(used) = quota["usedPercent"]
                .as_f64()
                .filter(|n| (0.0..=100.0).contains(n))
            else {
                self.quotas.remove(id);
                continue;
            };
            let reset = date(&quota["resetAt"]);
            if reset.is_some_and(|reset| reset <= now) || (reset.is_none() && used != 0.0) {
                continue;
            }
            // A forecast from the whole window's straight line, before recent
            // readings give a pace, is too rough to alert on.
            let forecast = quota["metrics"]["outlook"]["kind"] == "exhausts"
                && quota["metrics"]["outlook"]["basis"] != "window"
                && quota["metrics"]["outlook"]["beforeReset"] == true
                && reset.is_some();
            let critical = used >= 90.0;
            let exhausted = used >= 99.5;
            let at_risk = critical || exhausted || forecast;
            let advanced = old
                .as_ref()
                .and_then(|old| old.reset.zip(reset).map(|(o, n)| n > o && at >= o))
                .unwrap_or(false);
            let restored = old
                .as_ref()
                .is_some_and(|old| used == 0.0 && old.used - used >= 5.0);
            let cycle_changed = advanced || restored;
            let warned = old
                .as_ref()
                .filter(|_| !cycle_changed)
                .and_then(|o| o.warned)
                .filter(|until| *until > at);
            self.quotas.insert(
                id.into(),
                Observation {
                    at,
                    used,
                    reset,
                    critical,
                    exhausted,
                    at_risk,
                    warned,
                },
            );
            let Some(old) = old else {
                continue;
            };
            let alert = if cycle_changed {
                Some("quota-reset")
            } else if exhausted && !old.exhausted
                || at_risk && !old.at_risk && (critical || warned.is_none())
            {
                Some("quota-exhaustion")
            } else {
                None
            };
            let crossing_only = alert.is_none() && critical && !old.critical;
            let kind = alert.or(crossing_only.then_some("quota-exhaustion"));
            if let Some(kind) = kind {
                let crossing = if exhausted && (cycle_changed || !old.exhausted) {
                    "exhausted"
                } else if critical && (cycle_changed || !old.critical) {
                    "critical"
                } else {
                    "forecast"
                };
                let other = if kind == "quota-reset" {
                    quotas
                        .iter()
                        .filter(|q| {
                            q["id"] != id
                                && q["vendor"] == quota["vendor"]
                                && q["accountId"] == quota["accountId"]
                                && q["status"] != "stale"
                                && q["usedPercent"].as_f64().is_some_and(|n| n >= 99.5)
                                && date(&q["resetAt"]).is_some_and(|reset| reset > now)
                        })
                        .map(|q| json!({"id":q["id"],"name":q["name"]}))
                        .collect::<Vec<_>>()
                } else {
                    vec![]
                };
                let interval = date(&quota["metrics"]["outlook"]["exhaustsAt"])
                    .filter(|_| kind == "quota-exhaustion" && crossing == "forecast" && forecast)
                    .map(|end| (end - now).max(0) as f64 / 1000.0);
                self.push(&format!("{id}:{kind}:{at}"),json!({"kind":kind,"islandAlert":!crossing_only,"at":iso(at),"source":quota["vendor"],"quotaId":id,"accountId":quota["accountId"],"title":quota["name"],"usedPercent":used,"resetAt":quota["resetAt"],"crossing":crossing,"timeToExhaustSeconds":interval,"otherExhaustedWindows":other}));
                if kind == "quota-exhaustion" && !critical {
                    if let Some(entry) = self.quotas.get_mut(id) {
                        entry.warned = reset;
                    }
                }
                if cycle_changed && critical {
                    let crossing = if exhausted { "exhausted" } else { "critical" };
                    self.push(&format!("{id}:quota-exhaustion:{at}"),json!({"kind":"quota-exhaustion","islandAlert":false,"at":iso(at),"source":quota["vendor"],"quotaId":id,"accountId":quota["accountId"],"title":quota["name"],"usedPercent":used,"resetAt":quota["resetAt"],"crossing":crossing,"timeToExhaustSeconds":null,"otherExhaustedWindows":[]}));
                }
            }
        }
        let account_ids = accounts
            .iter()
            .filter_map(|a| a["id"].as_str())
            .collect::<HashSet<_>>();
        self.credits
            .retain(|id, _| account_ids.contains(id.as_str()));
        for account in accounts {
            let Some(id) = account["id"].as_str() else {
                continue;
            };
            let Some(at) = date(&account["checkedAt"]).or_else(|| date(&account["observedAt"]))
            else {
                continue;
            };
            if at > now || now.saturating_sub(at) > 1_800_000 || account["stale"] == true {
                continue;
            }
            let value = &account["resetCredits"];
            let Some(count) = value["availableCount"].as_u64() else {
                continue;
            };
            let old = self.credits.get(id);
            if old.is_some_and(|old| at <= old.at) {
                continue;
            }
            let ids = value["credits"].as_array().map(|rows| {
                rows.iter()
                    .filter_map(|c| c["id"].as_str().map(str::to_owned))
                    .collect::<HashSet<_>>()
            });
            let title = account["label"]
                .as_str()
                .or_else(|| account["email"].as_str())
                .or_else(|| account["plan"].as_str());
            let event=old.filter(|old|count>old.count).map(|old|{let new=value["credits"].as_array().into_iter().flatten().filter(|c|old.ids.as_ref().is_some_and(|ids|c["id"].as_str().is_some_and(|id|!ids.contains(id)))).cloned().collect::<Vec<_>>();json!({"kind":"reset-credits","at":iso(at),"source":account["provider"],"accountId":id,"title":title,"added":count-old.count,"availableCount":count,"newCredits":new})});
            let previous_ids = old.and_then(|old| old.ids.clone());
            self.credits.insert(
                id.into(),
                Credits {
                    at,
                    count,
                    ids: ids.or(previous_ids),
                },
            );
            if let Some(event) = event {
                self.push(&format!("{id}:credits:{at}"), event);
            }
        }
        json!({"revision":self.revision,"items":self.events,"workbuddyProbe":self.workbuddy_probe})
    }
}

#[cfg(test)]
mod tests;

fn workbuddy_question(event: &Value) -> bool {
    event["source"] == "workbuddy" && event["kind"] == "task-permission"
}

fn pending_workbuddy_reply(event: &Value) -> bool {
    event["source"] == "workbuddy"
        && event["kind"] == "completion"
        && event["outcome"] == "completed"
        && event["workbuddyViewed"] != true
}

fn verified_workbuddy_block(labels: &[String], first: &str) -> bool {
    fn visible_text(text: &str) -> String {
        text.chars()
            .filter(|c| !c.is_whitespace() && *c != '`')
            .collect()
    }

    // Accessibility exposes rendered text, without Markdown emphasis marks.
    let expected = visible_text(&first.replace("**", "").replace("__", ""));
    !expected.is_empty() && labels.windows(2).enumerate().any(|(index, header)| {
        if header[0].trim() != "WorkBuddy"
            || !(header[1].starts_with("已完成") || header[1].starts_with("Completed"))
        {
            return false;
        }
        // Inline code and emphasis can split the first line across labels.
        // Match only from the reply's start.
        let mut actual = String::new();
        for label in labels.iter().skip(index + 2).take(8) {
            actual.push_str(&visible_text(label));
            if actual == expected {
                return true;
            }
            if !expected.starts_with(&actual) {
                break;
            }
        }
        false
    })
}

fn workbuddy_visible_match(events: &VecDeque<Value>, labels: &[String]) -> Option<usize> {
    let mut matching = events.iter().enumerate().filter(|(_, event)| {
        if event["source"] != "workbuddy" || event["kind"] != "completion" || event["outcome"] != "completed" || !event["sessionId"].is_string() || !event["turnId"].is_string() {
            return false;
        }
        let (Some(title), Some(message)) = (event["title"].as_str(), event["message"].as_str()) else {
            return false;
        };
        let Some(first) = message.lines().map(str::trim).find(|line| !line.is_empty()) else {
            return false;
        };
        // Require a session heading and a completed assistant block. The
        // same text in the prompt, composer, or sidebar is not evidence.
        first.chars().count() >= 10
            && labels.iter().take_while(|label| !label.starts_with("已完成") && !label.starts_with("Completed"))
                .any(|label| label.trim() == title.trim())
            && verified_workbuddy_block(labels, first)
    });
    let first = matching.next()?.0;
    (matching.next().is_none() && pending_workbuddy_reply(&events[first])).then_some(first)
}

impl AgentHudCore {
    pub fn has_pending_workbuddy_reply(&self) -> bool {
        self.island_events.events.iter().any(pending_workbuddy_reply)
    }

    pub fn observe_workbuddy_reply(&mut self, result: Result<Vec<String>, String>) -> bool {
        let tracker = &mut self.island_events;
        let (diagnosis, matched) = match result {
            Err(stage) => (json!({"stage":stage}), None),
            Ok(labels) => {
                let matched = workbuddy_visible_match(&tracker.events, &labels);
                let checks = tracker.events.iter().filter(|event| pending_workbuddy_reply(event)).map(|event| {
                    let title = event["title"].as_str().unwrap_or_default();
                    let first = event["message"].as_str().and_then(|message| message.lines().find(|line| !line.trim().is_empty())).unwrap_or_default().trim();
                    json!({"eventId":event["id"],"sessionId":event["sessionId"],"turnId":event["turnId"],
                           "titleVisible":!title.is_empty() && labels.iter().any(|label| label.trim() == title.trim()),
                           "replyTextVisible":!first.is_empty() && labels.iter().any(|label| label.trim() == first),
                           "assistantBlockVerified":verified_workbuddy_block(&labels, first)})
                }).collect::<Vec<_>>();
                (json!({"stage":"labels-read","visibleLabelCount":labels.len(),"checks":checks}), matched)
            }
        };
        if tracker.workbuddy_probe == diagnosis && matched.is_none() {
            return false;
        }
        tracker.workbuddy_probe = diagnosis;
        if let Some(index) = matched {
            tracker.events[index]["workbuddyViewed"] = json!(true);
            tracker.revision = tracker.revision.wrapping_add(1);
        }
        self.render.last = None;
        true
    }

    /// A visible native permission card has no trustworthy session ID or
    /// reply channel. Keep its notice out of the actionable approval queue.
    pub fn gemini_task_permission(&mut self, waiting: bool) -> bool {
        let tracker = &mut self.island_events;
        let pending = tracker
            .events
            .iter()
            .position(|row| row["kind"] == "task-permission" && row["source"] == "gemini");
        match (pending, waiting) {
            (None, true) => {
                let now = Utc::now().timestamp_millis();
                let message = crate::l10n::tr!(
                    "A task is waiting for permission. Review the request in Gemini Desktop."
                );
                tracker.push(&format!("gemini:task-permission:{now}"),
                    json!({"kind":"task-permission","source":"gemini","islandAlert":true,"at":iso(now),"title":agent_hud_agents::gemini::AGENT.name,"message":message}));
                true
            }
            (Some(index), false) => {
                tracker.events.remove(index);
                tracker.revision = tracker.revision.wrapping_add(1);
                true
            }
            _ => false,
        }
    }
}
