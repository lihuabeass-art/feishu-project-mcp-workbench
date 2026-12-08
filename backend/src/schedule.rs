//! 会话内事项安排。普通改期按回执处理；实测有损的清空路径暂时停用，写请求不重试。
use crate::{
    api::Session,
    detail,
    error::{BackendError, ErrorKind},
    mcp::{parse_tool_json, TodoSource},
    model::domain::WorkItemId,
};
use chrono::{DateTime, FixedOffset, NaiveDate, TimeZone};
use futures_util::stream::{self, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(1);

mod defects;
pub use defects::{load_defects, Defect, DefectRead};
mod cache;
pub use cache::{people_cache_scope, read_cached_people, save_cached_people};
mod avatars;
pub use avatars::load_avatar;
mod history;
pub use history::{load_calendar, load_calendar_in_space, load_people_calendar, load_calendar_with_progress, read_cached_people_calendar, CalendarResult, HistoryScope};
mod people;
mod people_refresh;
pub use people_refresh::{discover_people_items, refresh_people_item, PeopleItem, PeopleItemDiscovery, PeopleItemRefresh};
mod progress;
mod recovery;
use recovery::RepairRound;
pub use progress::{ScheduleProgress, ProgressSink};
pub use progress::load_profiles;
use progress::{publish, read_item};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Dates {
    pub start: String,
    pub end: String,
}
impl Dates {
    fn overlaps(&self, range: &Self) -> bool {
        !self.start.is_empty() && !self.end.is_empty()
            && self.start <= self.end && self.start <= range.end && self.end >= range.start
    }

    fn outside(&self, range: &Self) -> bool {
        !self.start.is_empty() && !self.end.is_empty()
            && self.start <= self.end && !self.overlaps(range)
    }
}
#[derive(Clone, Debug, Serialize)]
pub struct Identity {
    pub connection: String,
    pub project: String,
    pub r#type: String,
    pub item: String,
    pub node: String,
    pub scope: String,
    pub owner: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Person {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScopedPerson {
    pub connection: String,
    pub project: String,
    #[serde(flatten)]
    pub person: Person,
}

fn schedule_people(targets: &[Target]) -> Vec<ScopedPerson> {
    targets.iter().flat_map(|target| target.owners.iter().cloned().map(|person| ScopedPerson {
        connection: target.identity.connection.clone(),
        project: target.identity.project.clone(),
        person,
    })).collect()
}
#[derive(Clone, Debug, Serialize)]
pub struct Target {
    pub id: String,
    pub node_id: String,
    pub identity: Identity,
    pub title: String,
    pub node_name: String,
    pub node_status: String,
    /// 事项终态独立于节点状态，供人员排期判断能否补显事项。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_closed: Option<bool>,
    pub node_started_at_ms: Option<i64>,
    pub node_order: usize,
    pub schedule_required: bool,
    pub owner_name: String,
    pub owners: Vec<Person>,
    pub unknown_owner: bool,
    pub item_url: Option<String>,
    /// None 表示没有完整详情，空数组表示详情已读取但未提供所属项目。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub related_projects: Option<Vec<crate::catalog::RelatedProject>>,
    pub sources: Vec<String>,
    pub baseline: Dates,
    pub read_only_reason: Option<String>,
    /// 来源待办的聚合日期，没有确认节点或负责人归属。
    pub source_aggregate: bool,
    /// 超出近期窗口或仅从人员查询发现的节点，不进入我的排期。
    pub people_only: bool,
    pub cache_kind: &'static str,
    pub start_state: &'static str,
    pub end_state: &'static str,
    pub fetched_at_ms: Option<i64>,
}
#[derive(Clone, Debug, Serialize)]
pub struct SourceStatus {
    pub id: String,
    pub name: String,
    pub complete: bool,
    pub error: Option<String>,
    pub pages: u32,
}
#[derive(Clone, Debug, Serialize)]
pub struct FailedItem {
    pub project: String,
    pub r#type: String,
    pub item: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    pub sources: Vec<String>,
    pub message: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct LoadResult {
    pub session_id: String,
    pub connection: String,
    pub recent_range: Option<Dates>,
    pub history_scopes: Vec<HistoryScope>,
    pub defect_projects: Vec<String>,
    pub space_names: BTreeMap<String, String>,
    pub current_user: String,
    pub current_user_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_user_avatar: Option<String>,
    pub people_loaded: bool,
    /// 已读取事项的负责人资料，独立于当前视角的排期记录。
    pub people: Vec<ScopedPerson>,
    pub account_error: Option<String>,
    pub read_at_ms: i64,
    pub sources: Vec<SourceStatus>,
    pub targets: Vec<Target>,
    pub failed_items: usize,
    pub item_errors: Vec<FailedItem>,
    pub read_requests: usize,
}
#[derive(Debug, Deserialize)]
pub struct Change {
    pub id: String,
    pub start: String,
    pub end: String,
    #[serde(default)]
    pub cancel: bool,
}
#[derive(Debug, Serialize)]
pub struct TargetResult {
    pub id: String,
    pub result: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    pub message: &'static str,
}
#[derive(Debug, Serialize)]
pub struct SyncResult {
    pub targets: Vec<TargetResult>,
    pub write_requests: usize,
}

#[derive(Default)]
struct LoadState {
    processed_items: HashSet<(String, String, String)>,
    schedule_configs: BTreeMap<(String, String), Result<bool, ()>>,
    transition_required: BTreeMap<(String, String, String, String), Option<Value>>,
    detail_names: BTreeMap<(String, String), String>,
    detail_avatars: BTreeMap<(String, String), String>,
}

type TodoItem = (WorkItemId, String, BTreeSet<String>, Vec<(String, Value)>, Option<detail::ItemDetail>);
type TodoRead = (WorkItemId, String, BTreeSet<String>, Vec<(String, Value)>, Option<detail::ItemDetail>, Result<Vec<Value>, BackendError>);
type ExtraRead = (WorkItemId, String, BTreeSet<String>, Option<detail::ItemDetail>, Result<Vec<Value>, BackendError>);
type ScheduleConfigs = BTreeMap<(String, String), Result<bool, ()>>;

#[derive(Clone)]
pub struct ScheduleSession {
    pub view: LoadResult,
    pub space: Option<String>,
    fingerprint: String,
    frozen: HashSet<String>,
    frozen_nodes: HashSet<(String, String, String, String)>,
    unverified_write: bool,
    deferred_targets: Vec<Target>,
    processed_items: HashSet<(String, String, String)>,
    schedule_configs: BTreeMap<(String, String), Result<bool, ()>>,
    transition_required: BTreeMap<(String, String, String, String), Option<Value>>,
    detail_names: BTreeMap<(String, String), String>,
    detail_avatars: BTreeMap<(String, String), String>,
}

fn identify_targets(targets: &mut [Target]) {
    let mut occurrences = HashMap::new();
    for target in targets {
        target.owners.sort_by(|a, b| a.id.cmp(&b.id));
        if target.identity.owner.is_none() {
            if let Some(person) = target.owners.first() {
                target.owner_name = person.name.clone();
            }
        }
        let identity = json!([target.identity, target.source_aggregate]);
        let key = format!("{:x}", Sha256::digest(identity.to_string()));
        let occurrence = occurrences.entry(key.clone()).or_insert(0);
        target.id = format!("schedule:{key}:{occurrence}");
        *occurrence += 1;
    }
}

fn fingerprint(session: &Session) -> Result<String, BackendError> {
    let credential = session.credential()?;
    Ok(connection_fingerprint(&session.config.endpoint, credential.token().expose()))
}

fn connection_fingerprint(endpoint: &str, token: &str) -> String {
    format!(
        "{:x}",
        Sha256::digest(format!("{endpoint}\0{token}").as_bytes())
    )
}
fn txt(v: &Value) -> String {
    detail::text(v).unwrap_or_default()
}
fn date(v: &Value) -> Option<String> {
    if v.is_null() {
        return Some(String::new());
    }
    if let Some(s) = v.as_str() {
        let trimmed = s.trim();
        if trimmed.is_empty() || trimmed == "0" {
            return Some(String::new());
        }
        if date_ms(trimmed).is_some() {
            return Some(trimmed.to_owned());
        }
        let ms = trimmed.parse::<i64>().ok()?;
        if ms <= 0 {
            return (ms == 0).then(String::new);
        }
        let offset = FixedOffset::east_opt(8 * 3600).unwrap();
        return Some(
            DateTime::from_timestamp_millis(ms)?
                .with_timezone(&offset)
                .format("%Y-%m-%d")
                .to_string(),
        );
    }
    let ms = v.as_i64()?;
    if ms <= 0 {
        return (ms == 0).then(String::new);
    }
    let offset = FixedOffset::east_opt(8 * 3600).unwrap();
    Some(
        DateTime::from_timestamp_millis(ms)?
            .with_timezone(&offset)
            .format("%Y-%m-%d")
            .to_string(),
    )
}
fn dates(v: &Value) -> Option<Dates> {
    if v.is_null() {
        return Some(Dates {
            start: String::new(),
            end: String::new(),
        });
    }
    let obj = v.as_object()?;
    let start = match obj.get("estimate_start_time") {
        Some(val) => date(val)?,
        None => String::new(),
    };
    let end = match obj.get("estimate_finish_time") {
        Some(val) => date(val)?,
        None => String::new(),
    };
    Some(Dates { start, end })
}
fn date_ms(s: &str) -> Option<i64> {
    let d = NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()?;
    if d.format("%Y-%m-%d").to_string() != s {
        return None;
    }
    Some(
        FixedOffset::east_opt(8 * 3600)?
            .from_local_datetime(&d.and_hms_opt(0, 0, 0)?)
            .single()?
            .timestamp_millis(),
    )
}
fn user_name(v: &Value) -> String {
    let key = txt(&v["user_key"]);
    let names = ["name", "name_cn", "username"]
        .iter()
        .map(|k| txt(&v[*k]))
        .filter(|s| !s.trim().is_empty())
        .collect::<Vec<_>>();
    names
        .iter()
        .find(|name| !needs_real_name(&key, name))
        .or_else(|| names.iter().find(|name| **name != key))
        .or_else(|| names.first())
        .cloned()
        .unwrap_or_default()
}
fn user_avatar(v: &Value) -> Option<String> {
    [
        v.get("avatar_url"),
        v.pointer("/avatar/avatar_72"),
        v.pointer("/avatar/avatar_240"),
        v.pointer("/avatar/avatar_origin"),
        v.get("avatar"),
    ]
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .map(str::trim)
    .find(|s| s.starts_with("http://") || s.starts_with("https://"))
    .map(str::to_owned)
}

// Observed list_todo schedule is a node aggregate, never a personal or item date.
fn build_aggregate_targets(
    out: &mut Vec<Target>,
    sid: &str,
    id: &WorkItemId,
    rows: &[(String, Value)],
    reason: &str,
) {
    let mut identical = BTreeMap::<String, usize>::new();
    for (source, row) in rows {
        let Some(schedule) = row.get("schedule") else {
            continue;
        };
        if !schedule.is_object() {
            continue;
        }
        let start = schedule
            .get("start_time")
            .and_then(date)
            .unwrap_or_default();
        let end = schedule.get("end_time").and_then(date).unwrap_or_default();
        if start.is_empty() && end.is_empty() {
            continue;
        }
        let title = txt(&row["work_item_info"]["work_item_name"]);
        let node_name = txt(&row["node_info"]["node_name"]);
        let signature = row.to_string();
        if let Some(index) = identical.get(&signature) {
            if !out[*index].sources.contains(source) { out[*index].sources.push(source.clone()); }
            continue;
        }
        identical.insert(signature, out.len());
        out.push(Target {
            id: format!("{sid}:{}", out.len()),
            node_id: String::new(),
            identity: Identity {
                connection: String::new(),
                project: id.project_key.clone().unwrap_or_default(),
                r#type: id.work_item_type_key.clone().unwrap_or_default(),
                item: id.work_item_id.clone(),
                node: String::new(),
                scope: "node".into(),
                owner: None,
            },
            title: if title.is_empty() {
                id.work_item_id.clone()
            } else {
                title
            },
            node_name,
            node_status: String::new(),
            item_closed: None,
            node_started_at_ms: None,
            node_order: 0,
            schedule_required: true,
            owner_name: String::new(),
            owners: Vec::new(),
            unknown_owner: false,
            item_url: None,
            related_projects: None,
            sources: vec![source.clone()],
            baseline: Dates { start, end },
            read_only_reason: Some(reason.into()),
            source_aggregate: true,
            people_only: false,
            cache_kind: "source_summary", start_state: "unknown", end_state: "unknown", fetched_at_ms: None,
        });
    }
}

// Existing transport tests distinguish an explicit invalid token from insufficient scope.
// Such a receipt stops the queue, but does not prove the sent write had no effect.
fn explicit_auth_marker(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    text.contains("invalid_token") || text.contains("token expired") || text.contains("401 unauthorized")
}
fn explicit_auth_failure(payload: &crate::mcp::ToolResultPayload) -> bool {
    match &payload.structured {
        Some(value) => value.get("code").and_then(Value::as_i64) == Some(401) || ["error", "error_code", "code", "error_message", "message"]
            .iter()
            .filter_map(|key| value.get(*key))
            .any(|v| explicit_auth_marker(&v.to_string())),
        None => {
            let joined = payload.text_blocks.join("\n");
            (payload.is_error && explicit_auth_marker(&joined))
                || std::iter::once(joined.as_str())
                    .chain(payload.text_blocks.iter().map(String::as_str))
                    .filter_map(|text| serde_json::from_str::<Value>(text).ok())
                    .any(|value| value.get("code").and_then(Value::as_i64) == Some(401))
        }
    }
}

// Treat all unstructured text as one receipt: the shared JSON reader otherwise
// falls back to individual blocks and could ignore an adjacent error block.
fn schedule_receipt_accepted(payload: &crate::mcp::ToolResultPayload) -> bool {
    let combined = crate::mcp::ToolResultPayload {
        is_error: payload.is_error,
        structured: payload.structured.clone(),
        text_blocks: vec![payload.text_blocks.iter().filter(|s| !s.trim().is_empty()).cloned().collect::<Vec<_>>().join("\n")],
    };
    match crate::mcp::parse::parse_write_response("update_node", &combined) {
        Ok(Value::String(s)) if s == "success" => true,
        Ok(Value::Object(map)) => {
            let no_error = map.get("error").is_none_or(Value::is_null)
                && map.get("success").is_none_or(|v| v.as_bool() == Some(true))
                && map.get("code").is_none_or(|v| v.as_i64() == Some(0))
                && map.get("error_code").is_none_or(|v| v.as_i64() == Some(0))
                && map.get("error_message").is_none_or(|v| v.is_null() || v.as_str() == Some(""));
            no_error && (map.get("code").and_then(Value::as_i64) == Some(0) || map.get("success").and_then(Value::as_bool) == Some(true))
        },
        _ => false,
    }
}

impl ScheduleSession {
    pub fn has_uncertain(&self) -> bool {
        !self.frozen.is_empty() || !self.frozen_nodes.is_empty()
    }

    pub fn load(session: &Session) -> Result<Self, BackendError> {
        Self::load_internal(session, false)
    }

    pub fn load_mine(session: &Session) -> Result<Self, BackendError> {
        Self::load_internal(session, true)
    }

    pub fn load_recent(session: &Session, include_people: bool) -> Result<Self, BackendError> {
        Self::load_recent_with_progress(session, include_people, false, None)
    }

    pub fn load_recent_with_progress(session: &Session, include_people: bool, resume: bool, progress: ProgressSink) -> Result<Self, BackendError> {
        Self::load_recent_in_space(session, include_people, resume, progress, None)
    }

    pub fn load_recent_in_space(session: &Session, include_people: bool, resume: bool, progress: ProgressSink, space: Option<&str>) -> Result<Self, BackendError> {
        let now = chrono::Utc::now().with_timezone(&FixedOffset::east_opt(8 * 3600).unwrap());
        let monday = now.date_naive().week(chrono::Weekday::Mon).first_day();
        let range = Dates { start: monday.to_string(), end: (monday + chrono::Days::new(13)).to_string() };
        crate::diagnostics::schedule_read(|| Self::load_internal_traced(session, true, Some(range), include_people, resume, progress, space))
    }

    pub fn load_all(session: &Session) -> Result<Self, BackendError> {
        crate::diagnostics::schedule_read(|| {
            let mut schedule = Self::load_mine(session)?;
            crate::diagnostics::schedule_stage("schedule_credentials");
            let credential_started = std::time::Instant::now();
            match session.credential() {
                Ok(_) => {
                    let sid = schedule.view.session_id.clone();
                    schedule.load_people(session, &sid)?;
                }
                Err(error) => {
                    crate::diagnostics::record("schedule_credentials", credential_started, error.kind().as_str(), false);
                    crate::diagnostics::schedule_result(schedule.view.targets.len(), schedule.view.failed_items, false);
                    schedule.view.people_loaded = true;
                }
            }
            Ok(schedule)
        })
    }

    fn load_internal(session: &Session, filter_mine: bool) -> Result<Self, BackendError> {
        crate::diagnostics::schedule_read(|| Self::load_internal_traced(session, filter_mine, None, false, false, None, None))
    }

    fn load_internal_traced(session: &Session, filter_mine: bool, recent_range: Option<Dates>, include_people: bool, resume: bool, progress: ProgressSink, space: Option<&str>) -> Result<Self, BackendError> {
        crate::diagnostics::schedule_stage("schedule_credentials");
        let credential_started = std::time::Instant::now();
        let fingerprint = match fingerprint(session) {
            Ok(value) => value,
            Err(error) => {
                crate::diagnostics::record("schedule_credentials", credential_started, error.kind().as_str(), false);
                String::new()
            }
        };
        let sid = format!("{}-{}", crate::sync::now_ms(), NEXT.fetch_add(1, Ordering::Relaxed));
        let mut sources = personal_todo_statuses(session)?;
        let mut view = LoadResult {
            session_id: sid,
            connection: fingerprint.clone(),
            recent_range,
            history_scopes: Vec::new(),
            defect_projects: Vec::new(),
            space_names: BTreeMap::new(),
            current_user: String::new(),
            current_user_name: String::new(),
            current_user_avatar: None,
            people_loaded: !filter_mine || include_people,
            people: Vec::new(),
            account_error: None,
            read_at_ms: crate::sync::now_ms(),
            sources: Vec::new(),
            targets: Vec::new(),
            failed_items: 0,
            item_errors: Vec::new(),
            read_requests: 0,
        };
        let mut state = LoadState::default();
        let mut deferred_targets = Vec::new();
        let mut repair = RepairRound::default();
        let mut failed_extra_sources = BTreeMap::new();
        match session.credential() {
            Ok(credential) => {
                let client = crate::remote::shared(&session.config, &credential);
                let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
                crate::remote::runtime()?.block_on(crate::mcp::count_schedule_rpcs(
                    count.clone(),
                    async {
                        load_remote(
                            session,
                            client.as_ref(),
                            &fingerprint,
                            &mut view,
                            &mut sources,
                            &mut state,
                            progress,
                            space,
                        )
                        .await?;
                        retain_recent_targets(&mut view);
                        if filter_mine {
                            if !view.current_user.trim().is_empty() {
                                let mut extra = Vec::new();
                                if include_people && space.is_none() { repair = RepairRound::start(session, &fingerprint, &view.current_user, resume); }
                                crate::diagnostics::schedule_stage("schedule_related_items");
                                expand_cached_non_todo_items(
                                    session,
                                    client.clone(),
                                    &fingerprint,
                                    &view.session_id,
                                    &view.current_user,
                                    !include_people,
                                    &mut state.processed_items,
                                    &mut state.schedule_configs,
                                    &mut state.detail_names,
                                    &mut state.detail_avatars,
                                    &mut view.space_names,
                                    &mut view.item_errors,
                                    &mut failed_extra_sources,
                                    &mut extra,
                                    &view.targets,
                                    include_people.then_some(view.history_scopes.as_slice()),
                                    progress,
                                    &mut repair,
                                    space,
                                )
                                .await;
                                view.failed_items = view.item_errors.len();
                                view.targets.extend(extra);
                                retain_recent_targets(&mut view);
                            }
                            // 先补齐同一事项各节点的负责人，避免我的排期过滤后丢失他人头像。
                            crate::diagnostics::schedule_stage("schedule_people");
                            finish_person_names_with_details(
                                session,
                                &view.current_user,
                                &view.current_user_name,
                                view.current_user_avatar.as_deref(),
                                &state.detail_names,
                                &state.detail_avatars,
                                &mut view.targets,
                            );
                            backfill_missing_people_remote(
                                session,
                                client.as_ref(),
                                &mut view,
                                &mut state.detail_names,
                                &mut state.detail_avatars,
                                progress.is_some(),
                            )
                            .await;
                            if !include_people {
                                for target in std::mem::take(&mut view.targets) {
                                    if !target.people_only && is_mine_target(&target, &view.current_user) {
                                        view.targets.push(target);
                                    } else {
                                        deferred_targets.push(target);
                                    }
                                }
                            }
                            crate::diagnostics::schedule_stage("schedule_required_fields");
                            state.transition_required.append(&mut repair.required);
                            resolve_schedule_required_remote(
                                client.as_ref(),
                                &mut view.targets,
                                &state.schedule_configs,
                                &mut state.transition_required,
                            )
                            .await;
                        } else {
                            finish_person_names_with_details(
                                session,
                                &view.current_user,
                                &view.current_user_name,
                                view.current_user_avatar.as_deref(),
                                &state.detail_names,
                                &state.detail_avatars,
                                &mut view.targets,
                            );
                            crate::diagnostics::schedule_stage("schedule_required_fields");
                            resolve_schedule_required_remote(
                                client.as_ref(),
                                &mut view.targets,
                                &state.schedule_configs,
                                &mut state.transition_required,
                            )
                            .await;
                        }
                        crate::diagnostics::schedule_result(view.targets.len(), view.item_errors.len(),
                            view.account_error.is_none() && view.item_errors.is_empty()
                                && sources.iter().all(|s| s.complete && s.error.is_none()) && failed_extra_sources.is_empty());
                        Ok::<(), BackendError>(())
                    },
                ))?;
                view.read_requests = count.load(Ordering::Relaxed);
            }
            Err(error) => {
                crate::diagnostics::record("schedule_credentials", credential_started, error.kind().as_str(), false);
                view.account_error = Some("未能确认当前飞书账号，请检查连接后重试".into());
                for source in &mut sources {
                    source.error = Some("无法读取个人待办，请检查连接后重试".into());
                }
                crate::diagnostics::schedule_result(0, 0, false);
            }
        }
        view.sources = sources;
        if filter_mine {
            ensure_target_sources_in_view(
                session,
                &mut view.sources,
                &view.targets,
                &view.item_errors,
                &failed_extra_sources,
            );
        }
        view.read_at_ms = crate::sync::now_ms();
        identify_targets(&mut view.targets);
        repair.finish(&view, &state.schedule_configs, &state.transition_required);
        Ok(Self {
            view,
            space: space.map(str::to_owned),
            fingerprint,
            frozen: HashSet::new(),
            frozen_nodes: HashSet::new(),
            unverified_write: false,
            deferred_targets,
            processed_items: state.processed_items,
            schedule_configs: state.schedule_configs,
            transition_required: state.transition_required,
            detail_names: state.detail_names,
            detail_avatars: state.detail_avatars,
        })
    }

    pub fn load_people(&mut self, session: &Session, session_id: &str) -> Result<(), BackendError> {
        self.load_people_with_progress(session, session_id, None)
    }

    pub fn load_people_with_progress(&mut self, session: &Session, session_id: &str, progress: ProgressSink) -> Result<(), BackendError> {
        crate::diagnostics::schedule_read(|| self.load_people_traced(session, session_id, progress))
    }

    /// 成员读取使用会话副本。只合并读取扩展，保留读取期间的写入基线与不确定状态。
    pub fn merge_people(&mut self, mut expanded: Self) -> bool {
        if self.view.people_loaded {
            return false;
        }
        let baselines: HashMap<_, _> = self.view.targets.iter()
            .map(|target| (&target.id, &target.baseline)).collect();
        let mut cacheable = !self.unverified_write && !self.has_uncertain();
        for target in &mut expanded.view.targets {
            if let Some(&baseline) = baselines.get(&target.id) {
                if target.baseline != *baseline {
                    target.baseline = baseline.clone();
                    target.schedule_required |= has_complete_schedule_dates(baseline);
                    cacheable = false;
                }
            }
        }
        expanded.frozen = std::mem::take(&mut self.frozen);
        expanded.frozen_nodes = std::mem::take(&mut self.frozen_nodes);
        expanded.unverified_write = self.unverified_write;
        *self = expanded;
        cacheable
    }

    fn load_people_traced(&mut self, session: &Session, session_id: &str, progress: ProgressSink) -> Result<(), BackendError> {
        crate::diagnostics::schedule_stage("schedule_credentials");
        if self.view.session_id != session_id || fingerprint(session)? != self.fingerprint {
            return Err(BackendError::conflict("排期会话或连接已变化，请重新读取"));
        }
        if self.view.people_loaded {
            crate::diagnostics::schedule_result(self.view.targets.len(), self.view.failed_items,
                self.view.account_error.is_none() && self.view.failed_items == 0 && self.view.item_errors.is_empty()
                    && self.view.sources.iter().all(|s| s.complete && s.error.is_none()));
            return Ok(());
        }
        let credential = session.credential()?;
        let client = crate::remote::shared(&session.config, &credential);
        let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut repair = if self.space.is_none() {
            RepairRound::start(session, &self.fingerprint, &self.view.current_user, false)
        } else { RepairRound::default() };
        crate::remote::runtime()?.block_on(crate::mcp::count_schedule_rpcs(count.clone(), async {
            crate::diagnostics::schedule_stage("schedule_team_items");
            self.view.targets.append(&mut self.deferred_targets);
            publish(progress, &self.fingerprint, &self.view.current_user, &self.view.targets);
            let mut extra_targets = Vec::new();
            let mut failed_extra_sources = BTreeMap::new();
            expand_cached_non_todo_items(
                session,
                client.clone(),
                &self.fingerprint,
                &self.view.session_id,
                &self.view.current_user,
                false,
                &mut self.processed_items,
                &mut self.schedule_configs,
                &mut self.detail_names,
                &mut self.detail_avatars,
                &mut self.view.space_names,
                &mut self.view.item_errors,
                &mut failed_extra_sources,
                &mut extra_targets,
                &self.view.targets,
                Some(&self.view.history_scopes),
                progress,
                &mut repair,
                self.space.as_deref(),
            )
            .await;
            self.view.failed_items = self.view.item_errors.len();
            self.view.targets.extend(extra_targets);
            retain_recent_targets(&mut self.view);
            ensure_target_sources_in_view(
                session,
                &mut self.view.sources,
                &self.view.targets,
                &self.view.item_errors,
                &failed_extra_sources,
            );
            crate::diagnostics::schedule_stage("schedule_required_fields");
            resolve_schedule_required_remote(
                client.as_ref(),
                &mut self.view.targets,
                &self.schedule_configs,
                &mut self.transition_required,
            )
            .await;
            crate::diagnostics::schedule_stage("schedule_people");
            finish_person_names_with_details(
                session,
                &self.view.current_user,
                &self.view.current_user_name,
                self.view.current_user_avatar.as_deref(),
                &self.detail_names,
                &self.detail_avatars,
                &mut self.view.targets,
            );
            backfill_missing_people_remote(
                session,
                client.as_ref(),
                &mut self.view,
                &mut self.detail_names,
                &mut self.detail_avatars,
                progress.is_some(),
            )
            .await;
            crate::diagnostics::schedule_result(self.view.targets.len(), self.view.item_errors.len(),
                self.view.account_error.is_none() && self.view.item_errors.is_empty()
                    && self.view.sources.iter().all(|s| s.complete && s.error.is_none()));
            Ok::<(), BackendError>(())
        }))?;
        self.view.people_loaded = true;
        identify_targets(&mut self.view.targets);
        repair.finish(&self.view, &self.schedule_configs, &self.transition_required);
        self.view.read_requests += count.load(Ordering::Relaxed);
        self.view.read_at_ms = crate::sync::now_ms();
        Ok(())
    }

    pub fn sync(
        &mut self,
        session: &Session,
        session_id: &str,
        changes: Vec<Change>,
    ) -> Result<SyncResult, BackendError> {
        self.sync_with_lock_timeout(session, session_id, changes, std::time::Duration::from_secs(30))
    }

    fn sync_with_lock_timeout(
        &mut self,
        session: &Session,
        session_id: &str,
        changes: Vec<Change>,
        lock_timeout: std::time::Duration,
    ) -> Result<SyncResult, BackendError> {
        if self.view.session_id != session_id || fingerprint(session)? != self.fingerprint {
            return Err(BackendError::conflict("排期会话或连接已变化，请重新读取"));
        }
        let mut seen = HashSet::new();
        let mut prepared = Vec::new();
        for change in changes {
            if !seen.insert(change.id.clone()) {
                return Err(BackendError::validation("排期目标重复"));
            }
            let target = self
                .view
                .targets
                .iter()
                .find(|t| t.id == change.id)
                .ok_or_else(|| BackendError::validation("排期目标不属于当前读取会话"))?;
            let node = (
                target.identity.project.clone(),
                target.identity.r#type.clone(),
                target.identity.item.clone(),
                target.identity.node.clone(),
            );
            if self.frozen.contains(&change.id) || self.frozen_nodes.contains(&node) {
                return Err(BackendError::validation(
                    "该节点存在结果不确定的排期，请先在飞书核对并重新读取",
                ));
            }
            if let Some(reason) = &target.read_only_reason {
                return Err(BackendError::validation(reason.clone()));
            }
            let (start, end) = (date_ms(&change.start), date_ms(&change.end));
            if change.cancel {
                // 2026-11-16 实测两种清空路径均丢失已传入的估分，并残留页面计算日期。
                // 在取得完整业务回读证据前，旧客户端及草稿也不得调用该写入路径。
                return Err(BackendError::validation("清空排期暂不可用：当前清空接口会清掉估分，且可能保留旧日期。草稿已保留，请在飞书中核对处理"));
            }
            if !change.cancel && (start.is_none() || end.is_none() || start > end) {
                return Err(BackendError::validation("请填写有效的开始和结束日期"));
            }
            if target.baseline.start == change.start && target.baseline.end == change.end {
                return Err(BackendError::validation("排期没有变化"));
            }
            prepared.push((target.clone(), change, start, end));
        }
        if prepared.is_empty() {
            return Err(BackendError::validation("没有可同步的排期变化"));
        }
        let credential = session.credential()?;
        let client = crate::remote::shared(&session.config, &credential);
        let rpc_count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        crate::remote::runtime()?.block_on(crate::mcp::count_schedule_rpcs(rpc_count.clone(), async {
            let mut result = SyncResult { targets: Vec::new(), write_requests: 0 };
            let mut stopped = false; let mut uncertain_nodes = HashSet::new();
            for (target, change, start, end) in prepared {
                let node = (target.identity.project.clone(), target.identity.r#type.clone(), target.identity.item.clone(), target.identity.node.clone());
                if stopped || uncertain_nodes.contains(&node) { result.targets.push(TargetResult { warning: None, id: change.id, result: "unsent", message: "本次未发送" }); continue; }
                let item_id = WorkItemId { project_key: Some(target.identity.project.clone()),
                    work_item_type_key: Some(target.identity.r#type.clone()), work_item_id: target.identity.item.clone() };
                let _access = match tokio::time::timeout(lock_timeout, crate::item_access::lock_workflow(&session.store, &item_id)).await {
                    Ok(access) => access,
                    Err(_) => { result.targets.push(TargetResult { warning: None, id: change.id, result: "unsent", message: "等待事项写入超时，本次未发送" }); continue; }
                };
                let request_id = format!("schedule-{}-{}-{}", std::process::id(), self.view.session_id, NEXT.fetch_add(1, Ordering::Relaxed));
                let record = crate::store::ActionRecord {
                    request_id: request_id.clone(),
                    item_id: format!("{}|{}|{}", target.identity.project, target.identity.r#type, target.identity.item),
                    action_kind: "schedule_planner".into(), target: match target.identity.owner.as_ref() {
                        Some(owner) => format!("{}|{}", target.identity.node, owner),
                        None => target.identity.node.clone(),
                    },
                    version: String::new(), status: "pending".into(), verified: false, detail: None,
                    created_at: crate::sync::now_ms(), finished_at: None,
                };
                match session.store.begin_action(&record) {
                    Ok(true) => {},
                    _ => { result.targets.push(TargetResult { warning: None, id: change.id, result: "unsent", message: "事项正在写入或台账不可用，本次未发送" }); continue; }
                }
                if session.store.mark_detail_refresh(&item_id).is_err() {
                    let _ = session.store.finish_action(&request_id, "failed", false, Some("本地缓存状态登记失败，未发送"), crate::sync::now_ms());
                    result.targets.push(TargetResult { warning: None, id: change.id, result: "unsent", message: "本地登记失败，本次未发送" });
                    continue;
                }
                let mut patch = json!({
                    "clear_schedule": false,
                    "is_auto": false,
                    "estimate_start_date": start,
                    "estimate_end_date": end,
                });
                let mut args = json!({"project_key":target.identity.project,"work_item_id":target.identity.item,"node_id":target.identity.node});
                if target.identity.scope == "personal" { patch["owners"] = json!([target.identity.owner]); args["schedules"] = json!([patch]); } else { args["node_schedule"] = patch; }
                let before_write = rpc_count.load(Ordering::Relaxed);
                let response = client.call_tool("update_node", args.as_object().unwrap()).await;
                let connection_error; let mut rejected = false;
                let (accepted, _receipt_note) = match response {
                    Ok(payload) => {
                        connection_error = explicit_auth_failure(&payload);
                        let accepted = schedule_receipt_accepted(&payload);
                        let note = (!accepted).then_some(if payload.is_error { "写入回执为工具错误" } else if payload.structured.is_some() { "结构化写入回执未确认成功" } else { "写入回执格式异常" });
                        (accepted, note)
                    },
                    Err(e) => { connection_error = matches!(e.kind(), ErrorKind::Auth | ErrorKind::Credential | ErrorKind::Connection) || matches!(&e, BackendError::Tool { code, message, .. } if *code == Some(401) || explicit_auth_marker(message)); rejected = matches!(e, BackendError::Permission { .. }) || rpc_count.load(Ordering::Relaxed) == before_write; (false, Some("写入请求响应异常")) }
                };
                let accepted = accepted && !connection_error;
                result.write_requests += rpc_count.load(Ordering::Relaxed).saturating_sub(before_write);
                let (status, detail) = if accepted { ("unknown", "收到成功回执，未回读核验") }
                    else if rejected { ("failed", if rpc_count.load(Ordering::Relaxed) == before_write { "请求未发送" } else { "请求被权限拒绝" }) }
                    else { ("unknown", "已发送，结果不确定") };
                let ledger_failed = session.store.finish_action(&request_id, status, false, Some(detail), crate::sync::now_ms()).is_err();
                if accepted {
                    self.unverified_write = true;
                    if let Some(t) = self.view.targets.iter_mut().find(|t| t.id == change.id) { t.baseline = Dates { start: change.start, end: change.end }; }
                    result.targets.push(TargetResult { warning: None, id: change.id, result: "accepted", message: if ledger_failed { "收到成功回执，未回读核验；本地台账记录失败" } else { "收到成功回执，未回读核验" } });
                } else if rejected {
                    stopped |= connection_error;
                    let message = if rpc_count.load(Ordering::Relaxed) == before_write { "请求未发送，请检查连接后重试" } else { "连接或权限拒绝了本次请求" };
                    result.targets.push(TargetResult { warning: None, id: change.id, result: "failed", message: if ledger_failed { "请求失败，本地台账记录失败" } else { message } });
                } else {
                    self.unverified_write = true;
                    self.frozen.insert(change.id.clone()); self.frozen_nodes.insert(node.clone()); uncertain_nodes.insert(node); stopped |= connection_error;
                    result.targets.push(TargetResult { warning: None, id: change.id, result: "uncertain", message: if ledger_failed { "暂时无法确认是否保存，请先在飞书核对；本地台账记录失败" } else { "暂时无法确认是否保存，请先在飞书核对" } });
                }
            }
            Ok(result)
        }))
    }
}

fn is_state_flow_row(row: &Value) -> bool {
    row.get("state_info").is_some_and(Value::is_object)
        && row.get("node_info").is_none_or(Value::is_null)
}

fn is_state_flow_detail(data: &Value) -> bool {
    data["work_item_attribute"]["work_item_mod"].as_str() == Some("状态流")
        || data["flow_kind"].as_str() == Some("state")
        || data["work_item_attribute"]["flow_kind"].as_str() == Some("state")
}

fn is_completed_or_aborted_detail(data: &Value) -> bool {
    let attr = &data["work_item_attribute"];
    if attr["is_aborted"].as_bool() == Some(true)
        || attr["abort_reason"].as_str().is_some_and(|s| !s.trim().is_empty())
        || attr["finish_status"].as_bool() == Some(true)
        || attr["finish_status"].as_str() == Some("true")
    {
        return true;
    }
    data["work_item_fields"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|f| {
            f["key"] == "finish_status"
                && (f["value"].as_bool() == Some(true) || f["value"].as_str() == Some("true"))
        })
}

fn is_mine_target(target: &Target, current_user: &str) -> bool {
    current_user.is_empty()
        || target.source_aggregate
        || target.unknown_owner
        || target.identity.owner.as_deref() == Some(current_user)
        || target.owners.iter().any(|p| p.id == current_user)
}

fn retain_recent_targets(view: &mut LoadResult) {
    if let Some(range) = &view.recent_range {
        for target in &mut view.targets {
            target.people_only |= target.baseline.outside(range);
            if target.people_only {
                add_history_scope(&mut view.history_scopes, &target.identity.project, &target.identity.r#type,
                    target.owners.iter().map(|owner| owner.id.as_str()));
            }
        }
    }
}

fn add_history_scope<'a>(scopes: &mut Vec<HistoryScope>, project: &str, kind: &str, users: impl Iterator<Item = &'a str>) {
    let index = scopes.iter().position(|scope| scope.project == project && scope.work_item_type == kind)
        .unwrap_or_else(|| {
            scopes.push(HistoryScope { project: project.to_owned(), work_item_type: kind.to_owned(), users: Vec::new() });
            scopes.len() - 1
        });
    for user in users {
        if !user.is_empty() && !scopes[index].users.iter().any(|existing| existing == user) {
            scopes[index].users.push(user.to_owned());
        }
    }
}

async fn read_schedule_account(client: &dyn TodoSource) -> Result<Value, BackendError> {
    let payload = client.call_tool("search_user_info", json!({"user_keys":["current_login_user()"]}).as_object().unwrap()).await?;
    let value = parse_tool_json("search_user_info", &payload)?;
    value.as_array().filter(|users| users.len() == 1)
        .and_then(|users| users.first()).filter(|user| !txt(&user["user_key"]).trim().is_empty())
        .cloned().ok_or_else(|| BackendError::parse("search_user_info", "未能确认当前飞书账号"))
}

type TodoIndex = BTreeMap<(String, String, String), (WorkItemId, String, BTreeSet<String>, Vec<(String, Value)>)>;

fn personal_todo_statuses(session: &Session) -> Result<Vec<SourceStatus>, BackendError> {
    let tables = session.config.source_tables()?;
    Ok(session.config.sources.iter()
        .filter(|source| source.enabled && matches!(source.kind, crate::model::source::SourceKind::PersonalTodo))
        .map(|source| SourceStatus { id: source.id.clone(),
            name: tables.iter().find(|table| table.id == source.id)
                .and_then(|table| table.display_name.clone()).unwrap_or_else(|| source.id.clone()),
            complete: false, error: None, pages: 0 }).collect())
}

async fn read_todo_index(session: &Session, client: &dyn TodoSource, statuses: &mut [SourceStatus]) -> Result<TodoIndex, BackendError> {
    let mut items = TodoIndex::new();
    let mut reads = stream::iter(statuses)
        .map(|status| read_todo_source(session, client, status))
        .buffered(4);
    while let Some(result) = reads.next().await {
        for (key, (id, title, sources, rows)) in result? {
            let entry = items.entry(key).or_insert_with(|| (id, String::new(), BTreeSet::new(), Vec::new()));
            if entry.1.is_empty() {
                entry.1 = title;
            }
            entry.2.extend(sources);
            entry.3.extend(rows);
        }
    }
    Ok(items)
}

async fn read_todo_source(session: &Session, client: &dyn TodoSource, status: &mut SourceStatus) -> Result<TodoIndex, BackendError> {
    let mut items = TodoIndex::new();
    {
        let source = session.config.sources.iter().find(|source| source.id == status.id).unwrap();
        if source.ensure_executable().is_err() {
            status.error = Some("个人待办来源配置不完整".into());
            return Ok(items);
        }
        let scope = match session.source_type_scope(&source.id) {
            Ok(scope) => scope,
            Err(_) => { status.error = Some("无法读取来源范围".into()); return Ok(items); }
        };
        let reader = crate::source_query::SourceReader::new(client, source, &session.store, scope.as_ref(), session.config.max_pages);
        let query = source.todo.as_ref().unwrap();
        let mut received = 0usize;
        let mut total = None;
        let mut seen_pages = HashSet::new();
        let mut seen_rows = HashSet::new();
        for page in crate::config::page_numbers(session.config.max_pages) {
            let started = std::time::Instant::now();
            let (rows, page_total) = match reader.schedule_page(&query.to_arguments(page)).await {
                Ok(result) => result,
                Err(error) => {
                    crate::diagnostics::schedule_todo_page_failure(page, started, &error);
                    status.error = Some("个人待办读取未完成，请重试".into());
                    break;
                }
            };
            status.pages += 1;
            if let Some(next_total) = page_total {
                if next_total < 0 || total.is_some_and(|previous| previous != next_total) {
                    status.error = Some("个人待办分页总数发生变化，读取未完成".into());
                }
                total = Some(next_total);
            }
            if !rows.is_empty() && !seen_pages.insert(serde_json::to_string(&rows)?) {
                status.error = Some("个人待办分页重复，读取未完成".into()); break;
            }
            let fingerprints: HashSet<_> = rows.iter().map(serde_json::to_string).collect::<Result<_, _>>()?;
            if fingerprints.iter().any(|row| seen_rows.contains(row)) {
                status.error = Some("个人待办分页存在重复记录，读取未完成".into());
            }
            seen_rows.extend(fingerprints);
            received += rows.len();
            let empty = rows.is_empty();
            for row in rows {
                let id = WorkItemId { project_key: detail::text(&row["project_key"]),
                    work_item_type_key: detail::text(&row["work_item_info"]["work_item_type_key"]),
                    work_item_id: txt(&row["work_item_info"]["work_item_id"]) };
                let (project, kind, item) = id.key_tuple();
                if id.project_key.as_deref().is_none_or(|value| value.trim().is_empty())
                    || id.work_item_type_key.as_deref().is_none_or(|value| value.trim().is_empty())
                    || item.trim().is_empty() {
                    status.error = Some("部分待办身份不完整，读取未完成".into()); continue;
                }
                if scope.as_ref().is_some_and(|scope| !scope.allows(&project, &kind)) { continue; }
                let title = txt(&row["work_item_info"]["work_item_name"]);
                let entry = items.entry((project, kind, item)).or_insert_with(|| (id, title.clone(), BTreeSet::new(), Vec::new()));
                if entry.1.is_empty() && !title.is_empty() {
                    entry.1 = title;
                }
                entry.2.insert(source.id.clone());
                entry.3.push((source.id.clone(), row));
            }
            if empty {
                if total.is_some_and(|n| n < 0 || received < n as usize) { status.error = Some("个人待办分页不完整，请重试".into()); }
                else if status.error.is_none() { status.complete = true; }
                break;
            }
            if total.is_some_and(|n| n >= 0 && received > n as usize) {
                status.error = Some("个人待办分页数量与总数不一致，读取未完成".into());
                break;
            }
            if total.is_some_and(|n| n >= 0 && received == n as usize) {
                if status.error.is_none() { status.complete = true; }
                break;
            }
            if page == session.config.max_pages { status.error = Some("个人待办分页达到上限，读取未完成".into()); }
        }
    }
    Ok(items)
}

async fn load_remote(
    session: &Session,
    client: &dyn TodoSource,
    fingerprint: &str,
    view: &mut LoadResult,
    statuses: &mut [SourceStatus],
    state: &mut LoadState,
    progress: ProgressSink<'_>,
    space: Option<&str>,
) -> Result<(), BackendError> {
    let account = async {
        crate::diagnostics::schedule_stage("schedule_account");
        read_schedule_account(client).await
    };
    let todos = async {
        crate::diagnostics::schedule_stage("schedule_todos");
        read_todo_index(session, client, statuses).await
    };
    let (account, items) = tokio::join!(account, todos);
    match account {
        Ok(user) => {
            view.current_user = txt(&user["user_key"]);
            view.current_user_name = user_name(&user);
            view.current_user_avatar = user_avatar(&user);
        }
        Err(_) => view.account_error = Some("未能确认当前飞书账号，请检查连接后重试".into()),
    }
    let mut items = items?;
    if let Some(space) = space { items.retain(|(project, _, _), _| project == space); }
    view.defect_projects = items.keys().filter(|(_, kind, _)| kind == "issue")
        .map(|(project, _, _)| project.clone()).collect::<BTreeSet<_>>().into_iter().collect();
    let cached_flow_kinds: HashMap<(String, String, String), crate::model::domain::FlowKind> = session
        .store
        .query_items(&crate::store::ItemFilter {
            limit: Some(i64::MAX),
            ..Default::default()
        })
        .unwrap_or_default()
        .into_iter()
        .map(|row| (row.item.id.key_tuple(), row.item.flow.kind))
        .collect();
    let mut todo_items = Vec::new();
    for (key_tuple, (id, title, sources, rows)) in items {
        state.processed_items.insert(key_tuple.clone());
        let cached_detail = session.store.item_detail(&id).ok().flatten();
        if rows
            .iter()
            .any(|(_, row)| is_state_flow_row(row) || row["is_completed"].as_bool() == Some(true))
            || cached_detail
                .as_ref()
                .is_some_and(|d| is_state_flow_detail(&d.data) || is_completed_or_aborted_detail(&d.data))
            || cached_flow_kinds.get(&key_tuple) == Some(&crate::model::domain::FlowKind::State)
        {
            continue;
        }
        todo_items.push((id, title, sources, rows, cached_detail));
    }
    if view.recent_range.is_some() {
        for (id, _, _, _, detail) in &todo_items {
            let (project, kind, _) = id.key_tuple();
            let owners: Vec<_> = detail.as_ref().and_then(|detail| detail.data["work_item_current_node"].as_array())
                .into_iter().flatten().filter_map(|node| node["owners"].as_array()).flatten()
                .filter_map(|owner| owner.as_str().or_else(|| owner["user_key"].as_str()).or_else(|| owner["key"].as_str()))
                .collect();
            add_history_scope(&mut view.history_scopes, &project, &kind, owners.into_iter());
        }
    }
    read_todo_nodes(session, client, fingerprint, view, statuses, state, todo_items, progress).await;
    Ok(())
}

async fn read_todo_nodes(
    session: &Session,
    client: &dyn TodoSource,
    fingerprint: &str,
    view: &mut LoadResult,
    statuses: &mut [SourceStatus],
    state: &mut LoadState,
    todo_items: Vec<TodoItem>,
    progress: ProgressSink<'_>,
) {
    crate::diagnostics::schedule_stage("schedule_nodes");
    let mut types = BTreeSet::new();
    let first = view.targets.len();
    let mut reads = stream::iter(todo_items)
        .map(|(id, title, sources, rows, cached_detail)| async move {
            let (nodes, item_detail) = read_item(client, fingerprint, &id, cached_detail, None, false, session.config.max_pages).await;
            (id, title, sources, rows, item_detail, nodes)
        })
        .buffer_unordered(4)
        .ready_chunks(4);
    while let Some(fetched) = reads.next().await {
        types.extend(schedule_config_keys(fetched.iter().map(|(id, _, _, _, detail, nodes)| (id, detail.as_ref(), nodes))));
        let start = view.targets.len();
        append_todo_targets(session, fingerprint, view, statuses, state, fetched);
        publish(progress, fingerprint, &view.current_user, &view.targets[start..]);
    }
    read_schedule_configs(client, session.config.max_pages, &mut state.schedule_configs, types).await;
    apply_schedule_configs(&mut view.targets[first..], &state.schedule_configs, |id| {
        if let Some(status) = statuses.iter_mut().find(|s| s.id == id) {
            status.complete = false;
            status.error = Some("节点排期字段配置读取未完成，请重试".into());
        }
    });
    view.failed_items = view.item_errors.len();
}

fn append_todo_targets(session: &Session, fingerprint: &str, view: &mut LoadResult,
    statuses: &mut [SourceStatus], state: &mut LoadState, fetched: Vec<TodoRead>) {
    for (id, mut title, sources, rows, cached_detail, nodes_result) in fetched {
        let first = view.targets.len();
        let related_projects = cached_detail.as_ref().map(|detail| crate::catalog::related_projects(&detail.data));
        if let Some(detail) = cached_detail.as_ref() {
            if title.trim().is_empty() {
                title = txt(&detail.data["work_item_attribute"]["work_item_name"]);
            }
        }
        match nodes_result {
            Ok(nodes) => {
                if nodes.is_empty() {
                    let detail = cached_detail;
                    if detail.as_ref().is_some_and(|d| {
                        is_state_flow_detail(&d.data) || is_completed_or_aborted_detail(&d.data)
                    }) {
                        continue;
                    }
                    if let Some(d) = &detail {
                        if title.trim().is_empty() {
                            title = txt(&d.data["work_item_attribute"]["work_item_name"]);
                        }
                    }
                    for status in statuses.iter_mut().filter(|status| sources.contains(&status.id)) {
                        status.complete = false;
                    }
                    build_aggregate_targets(&mut view.targets, &view.session_id, &id, &rows, "节点详情为空，来源排期仅供查看");
                    for target in &mut view.targets[first..] {
                        target.related_projects.clone_from(&related_projects);
                    }
                    view.item_errors.push(FailedItem {
                        project: id.project_key.clone().unwrap_or_default(),
                        r#type: id.work_item_type_key.clone().unwrap_or_default(),
                        item: id.work_item_id.clone(),
                        title: title.clone(),
                        sources: sources.iter().cloned().collect(),
                        message: "未取得该待办的节点排期，请重试".into(),
                    });
                    continue;
                }
                let detail = cached_detail;
                if detail.as_ref().is_some_and(|d| {
                    is_state_flow_detail(&d.data) || is_completed_or_aborted_detail(&d.data)
                }) {
                    continue;
                }
                let project = id.project_key.as_deref().unwrap_or_default();
                if let Some(detail) = &detail {
                    if title.trim().is_empty() {
                        title = txt(&detail.data["work_item_attribute"]["work_item_name"]);
                    }
                    record_detail_people(
                        project,
                        &detail.data,
                        &mut state.detail_names,
                        &mut state.detail_avatars,
                    );
                }
                let item_url = detail
                    .as_ref()
                    .and_then(|d| crate::workflow::item_url(&session.config.endpoint, &id, &d.data));
                let nodes_incomplete = nodes.iter().any(node_data_incomplete);
                for (node_order, node) in nodes.into_iter().enumerate() {
                    build_targets_with_order(&mut view.targets, &view.session_id, fingerprint, &view.current_user, &id,
                        if title.is_empty() { &id.work_item_id } else { &title }, &sources, &node, node_order);
                }
                for target in &mut view.targets[first..] {
                    target.item_url = item_url.clone();
                    target.item_closed = detail.as_ref().map(|_| false);
                    target.related_projects.clone_from(&related_projects);
                    target.node_started_at_ms = detail.as_ref().and_then(|d| current_node_started_at(&d.data, &target.identity.node));
                }
                if nodes_incomplete || view.targets[first..].iter().any(incomplete_target) {
                    for status in statuses.iter_mut().filter(|status| sources.contains(&status.id)) {
                        status.complete = false;
                    }
                    view.item_errors.push(FailedItem {
                        project: id.project_key.clone().unwrap_or_default(),
                        r#type: id.work_item_type_key.clone().unwrap_or_default(),
                        item: id.work_item_id.clone(),
                        title: title.clone(),
                        sources: sources.iter().cloned().collect(),
                        message: "部分节点身份或排期数据不完整，仅显示可确认内容".into(),
                    });
                }
            },
            Err(err) => {
                if cached_detail.as_ref().is_some_and(|d| {
                    is_state_flow_detail(&d.data) || is_completed_or_aborted_detail(&d.data)
                }) {
                    continue;
                }
                if matches!(err.kind(), ErrorKind::Tool | ErrorKind::Parse) {
                    let detail = cached_detail;
                    if detail.as_ref().is_some_and(|d| {
                        is_state_flow_detail(&d.data) || is_completed_or_aborted_detail(&d.data)
                    }) {
                        continue;
                    }
                    if let Some(d) = &detail {
                        if title.trim().is_empty() {
                            title = txt(&d.data["work_item_attribute"]["work_item_name"]);
                        }
                    }
                } else if let Some(d) = &cached_detail {
                    if title.trim().is_empty() {
                        title = txt(&d.data["work_item_attribute"]["work_item_name"]);
                    }
                }
                for status in statuses.iter_mut().filter(|status| sources.contains(&status.id)) {
                    status.complete = false;
                }
                build_aggregate_targets(&mut view.targets, &view.session_id, &id, &rows, "节点读取未完成，来源排期仅供查看");
                for target in &mut view.targets[first..] {
                    target.related_projects.clone_from(&related_projects);
                }
                view.item_errors.push(FailedItem {
                    project: id.project_key.unwrap_or_default(),
                    r#type: id.work_item_type_key.unwrap_or_default(),
                    item: id.work_item_id,
                    title,
                    sources: sources.into_iter().collect(),
                    message: "节点读取未完成，请重试".into(),
                });
            }
        }
    }
}

async fn read_nodes_and_detail(
    client: &dyn TodoSource,
    id: &WorkItemId,
    mut item_detail: Option<detail::ItemDetail>,
    max_pages: u32,
) -> (Result<Vec<Value>, BackendError>, Option<detail::ItemDetail>) {
    let nodes = fetch_nodes(client, id, max_pages).await;
    if item_detail.is_none() && (nodes.is_ok() || nodes.as_ref().is_err_and(|error| matches!(error.kind(), ErrorKind::Tool | ErrorKind::Parse))) {
        item_detail = detail::fetch(client, id, max_pages).await.ok();
    }
    (nodes, item_detail)
}

fn schedule_config_keys<'a>(
    items: impl Iterator<Item = (&'a WorkItemId, Option<&'a detail::ItemDetail>, &'a Result<Vec<Value>, BackendError>)>,
) -> BTreeSet<(String, String)> {
    items.filter(|(_, detail, nodes)| {
        nodes.as_ref().is_ok_and(|nodes| !nodes.is_empty()) &&
            !detail.is_some_and(|detail| is_state_flow_detail(&detail.data) || is_completed_or_aborted_detail(&detail.data))
    }).map(|(id, _, _)| (
        id.project_key.clone().unwrap_or_default(),
        id.work_item_type_key.clone().unwrap_or_default(),
    )).collect()
}

fn apply_schedule_configs(targets: &mut [Target], configs: &ScheduleConfigs, mut failed: impl FnMut(&str)) {
    for row in targets.iter_mut().filter(|r| !r.source_aggregate && r.item_closed != Some(true)) {
        let config = configs.get(&(row.identity.project.clone(), row.identity.r#type.clone()));
        if config == Some(&Ok(true)) { continue; }
        let reason = if config == Some(&Err(())) {
            for id in &row.sources { failed(id); }
            "节点排期配置读取失败，仅供查看"
        } else { "未找到节点排期字段配置，仅供查看" };
        row.read_only_reason.get_or_insert_with(|| reason.into());
    }
}

async fn read_schedule_configs(client: &dyn TodoSource, max_pages: u32, configs: &mut ScheduleConfigs,
    types: BTreeSet<(String, String)>) {
    let missing: Vec<_> = types.into_iter().filter(|key| !configs.contains_key(key)).collect();
    let mut reads = stream::iter(missing).map(|(project, kind)| async move {
        let result = fetch_node_schedule_config(client, &project, &kind, max_pages).await;
        ((project, kind), result.map_err(|_| ()))
    }).buffer_unordered(4);
    while let Some((key, result)) = reads.next().await {
        configs.insert(key, result);
    }
}

async fn expand_cached_non_todo_items(
    session: &Session,
    client: std::sync::Arc<crate::remote::Remote>,
    fingerprint: &str,
    session_id: &str,
    current_user: &str,
    only_mine_related: bool,
    processed_items: &mut HashSet<(String, String, String)>,
    schedule_configs: &mut BTreeMap<(String, String), Result<bool, ()>>,
    detail_names: &mut BTreeMap<(String, String), String>,
    detail_avatars: &mut BTreeMap<(String, String), String>,
    space_names: &mut BTreeMap<String, String>,
    item_errors: &mut Vec<FailedItem>,
    failed_sources: &mut BTreeMap<String, String>,
    out_targets: &mut Vec<Target>,
    live_targets: &[Target],
    history_scopes: Option<&[HistoryScope]>,
    progress: ProgressSink<'_>,
    repair: &mut RepairRound,
    space: Option<&str>,
) {
    let mut allowed_sources: BTreeMap<String, Option<crate::store::TypeScope>> = BTreeMap::new();
    for source in &session.config.sources {
        if source.enabled
            && !matches!(source.kind, crate::model::source::SourceKind::PersonalTodo)
            && source.ensure_executable().is_ok()
        {
            if let Ok(scope) = session.source_type_scope(&source.id) {
                allowed_sources.insert(source.id.clone(), scope);
            }
        }
    }
    let cached_items = if allowed_sources.is_empty() { Vec::new() } else {
        session.store.query_items(&crate::store::ItemFilter {
            limit: Some(i64::MAX), ..Default::default()
        }).unwrap_or_default()
    };
    let mut extra_items = Vec::new();
    for cached in cached_items {
        let id = cached.item.id.clone();
        let (project, kind, item_num) = id.key_tuple();
        if space.is_some_and(|space| space != project) { continue; }
        if project.trim().is_empty() || kind.trim().is_empty() || item_num.trim().is_empty() {
            continue;
        }
        let sources: BTreeSet<String> = cached
            .source_ids
            .iter()
            .filter(|sid| {
                allowed_sources
                    .get(*sid)
                    .is_some_and(|scope| scope.as_ref().is_none_or(|s| s.allows(&project, &kind)))
            })
            .cloned()
            .collect();
        if sources.is_empty() {
            continue;
        }
        if processed_items.contains(&(project.clone(), kind.clone(), item_num.clone())) {
            continue;
        }
        if cached.is_completed == Some(true) {
            continue;
        }
        if cached.item.flow.kind == crate::model::domain::FlowKind::State {
            continue;
        }
        let cached_detail = session.store.item_detail(&id).ok().flatten();
        if cached_detail.as_ref().is_some_and(|d| is_completed_or_aborted_detail(&d.data)) {
            continue;
        }
        if cached_detail.as_ref().is_some_and(|d| is_state_flow_detail(&d.data)) {
            continue;
        }
        if only_mine_related {
            let related = !current_user.trim().is_empty()
                && (cached.item.raw_json.contains(current_user)
                    || cached_detail
                        .as_ref()
                        .is_some_and(|d| d.data.to_string().contains(current_user)));
            if !related {
                continue;
            }
        }
        processed_items.insert((project, kind, item_num));
        extra_items.push(ExtraItem {
            id,
            title: cached.item.name.unwrap_or_default(),
            sources,
            cached_detail,
            finished: false,
        });
    }
    let max_pages = session.config.max_pages;
    read_extra_items(
        session, client.as_ref(), fingerprint, session_id, current_user, extra_items, None,
        schedule_configs, detail_names, detail_avatars, item_errors, failed_sources, out_targets, progress, repair,
    ).await;

    let mut team_members = BTreeMap::<String, BTreeSet<String>>::new();
    if let Some(history_scopes) = history_scopes {
        crate::diagnostics::schedule_stage("schedule_associated_stories");
        let (associated, complete) = match crate::catalog::discover_spaces(client.as_ref(), Vec::new(), max_pages).await {
            Ok(discovery) => {
                for space in &discovery.spaces {
                    if let Some(name) = &space.name {
                        space_names.insert(space.project_key.clone(), name.clone());
                        if let Some(alias) = &space.simple_name {
                            space_names.entry(alias.clone()).or_insert_with(|| name.clone());
                        }
                    }
                }
                let spaces: Vec<_> = discovery.spaces.into_iter().filter(|entry| space.is_none_or(|space| entry.project_key == space)).collect();
                let (stories, complete, _) = people::associated_stories(client.as_ref(), &spaces, max_pages).await;
                (stories, complete)
            }
            Err(_) => (Vec::new(), false),
        };
        if !complete {
            failed_sources.insert(people::ASSOCIATED_SOURCE_ID.into(), "部分关联需求读取未完成，请重试".into());
        }
        let associated_items = associated.into_iter().filter_map(|story| {
            if !processed_items.insert(story.id.key_tuple()) { return None; }
            Some(ExtraItem {
                id: story.id, title: story.title, sources: BTreeSet::from([people::ASSOCIATED_SOURCE_ID.into()]),
                cached_detail: None, finished: story.finished,
            })
        }).collect();
        read_extra_items(
            session, client.as_ref(), fingerprint, session_id, current_user, associated_items, None,
            schedule_configs, detail_names, detail_avatars, item_errors, failed_sources, out_targets, progress, repair,
        ).await;

        for scope in history_scopes.iter().filter(|scope| scope.work_item_type == "story") {
            team_members.entry(scope.project.clone()).or_default().extend(scope.users.iter().cloned());
        }
        // 有些成员只出现在按需展开的工作来源里，应在读取这些节点后再补查成员事项。
        for target in live_targets.iter().chain(out_targets.iter())
            .filter(|target| target.identity.r#type == "story" && !target.source_aggregate) {
            team_members.entry(target.identity.project.clone()).or_default()
                .extend(target.owners.iter().map(|owner| owner.id.clone()));
        }
        let scopes: Vec<_> = team_members.iter().filter_map(|(project, members)| {
            let users: Vec<_> = members.iter().filter(|id| !id.is_empty() && id.as_str() != current_user).cloned().collect();
            (!users.is_empty()).then(|| HistoryScope { project: project.clone(), work_item_type: "story".into(), users })
        }).collect();
        let requests = scopes.iter().flat_map(|scope| scope.users.chunks(people::MEMBERS_PER_QUERY).map(move |users| (scope, users)));
        let mut reads = stream::iter(requests)
            .map(|(scope, users)| people::current_stories(client.as_ref(), scope, users, max_pages))
            .buffered(3);
        let mut team_items = Vec::new();
        while let Some(response) = reads.next().await {
            match response {
                Ok(items) => for story in items {
                    if processed_items.insert(story.id.key_tuple()) {
                        team_items.push(ExtraItem {
                            id: story.id, title: story.title, sources: BTreeSet::from([people::SOURCE_ID.into()]),
                            cached_detail: None, finished: false,
                        });
                    }
                },
                Err(_) => {
                    failed_sources.insert(people::SOURCE_ID.into(), "部分人员当前事项读取未完成，请重试".into());
                }
            }
        }
        read_extra_items(
            session, client.as_ref(), fingerprint, session_id, current_user, team_items, Some(&team_members),
            schedule_configs, detail_names, detail_avatars, item_errors, failed_sources, out_targets, progress, repair,
        ).await;
    }
}

struct ExtraItem {
    id: WorkItemId,
    title: String,
    sources: BTreeSet<String>,
    cached_detail: Option<detail::ItemDetail>,
    finished: bool,
}

fn associated_item_target(
    session: &Session, fingerprint: &str, id: &WorkItemId, title: &str,
    sources: &BTreeSet<String>, item: &detail::ItemDetail,
) -> Target {
    let summary = detail::summary(item, Value::Null);
    let schedule = &summary["schedule"];
    let baseline = Dates {
        start: schedule.get("start_time").and_then(date).unwrap_or_default(),
        end: schedule.get("end_time").and_then(date).unwrap_or_default(),
    };
    let scheduled = !baseline.start.is_empty() || !baseline.end.is_empty();
    let closed = is_completed_or_aborted_detail(&item.data);
    let node_status = if closed { "finished" } else { "" };
    Target {
        id: String::new(), node_id: String::new(),
        identity: Identity {
            connection: fingerprint.into(), project: id.project_key.clone().unwrap_or_default(),
            r#type: id.work_item_type_key.clone().unwrap_or_default(), item: id.work_item_id.clone(),
            node: String::new(), scope: "node".into(), owner: None,
        },
        title: if title.is_empty() {
            detail::text(&item.data["work_item_attribute"]["work_item_name"]).unwrap_or_else(|| id.work_item_id.clone())
        } else { title.into() },
        node_name: String::new(), node_status: node_status.into(), node_started_at_ms: None, node_order: 0,
        item_closed: Some(closed),
        schedule_required: false, owner_name: String::new(), owners: Vec::new(), unknown_owner: true,
        item_url: crate::workflow::item_url(&session.config.endpoint, id, &item.data),
        related_projects: Some(crate::catalog::related_projects(&item.data)),
        sources: sources.iter().cloned().collect(), baseline,
        read_only_reason: Some(if scheduled { "事项级排期，仅供查看" } else { "暂无可显示的排期，仅供查看" }.into()),
        source_aggregate: true, people_only: true, cache_kind: "associated_item",
        start_state: "unknown", end_state: "unknown", fetched_at_ms: Some(item.fetched_at_ms),
    }
}

async fn read_extra_items(
    session: &Session,
    client: &dyn TodoSource,
    fingerprint: &str,
    session_id: &str,
    current_user: &str,
    items: Vec<ExtraItem>,
    team_members: Option<&BTreeMap<String, BTreeSet<String>>>,
    schedule_configs: &mut ScheduleConfigs,
    detail_names: &mut BTreeMap<(String, String), String>,
    detail_avatars: &mut BTreeMap<(String, String), String>,
    item_errors: &mut Vec<FailedItem>,
    failed_sources: &mut BTreeMap<String, String>,
    out_targets: &mut Vec<Target>,
    progress: ProgressSink<'_>,
    repair: &mut RepairRound,
) {
    let max_pages = session.config.max_pages;
    let first = out_targets.len();
    let items: Vec<_> = items.into_iter().filter(|item| !repair.restore(item, current_user, team_members, schedule_configs, out_targets)).collect();
    publish(progress, fingerprint, current_user, &out_targets[first..]);
    let mut types = BTreeSet::new();
    let mut reads = stream::iter(items)
        .map(|ExtraItem { id, title, sources, cached_detail, finished }| async move {
            let associated = sources.contains(people::ASSOCIATED_SOURCE_ID).then_some(finished);
            let (nodes, item_detail) = read_item(client, fingerprint, &id, cached_detail,
                associated, team_members.is_some(), max_pages).await;
            (id, title, sources, item_detail, nodes)
        })
        .buffer_unordered(4)
        .ready_chunks(4);
    while let Some(fetched_extra) = reads.next().await {
        types.extend(schedule_config_keys(fetched_extra.iter().map(|(id, _, _, detail, nodes)| (id, detail.as_ref(), nodes))));
        let start = out_targets.len();
        append_extra_targets(session, fingerprint, session_id, current_user, team_members,
            detail_names, detail_avatars, item_errors, out_targets, fetched_extra, false);
        publish(progress, fingerprint, current_user, &out_targets[start..]);
    }
    read_schedule_configs(client, max_pages, schedule_configs, types).await;
    apply_schedule_configs(&mut out_targets[first..], schedule_configs, |id| {
        failed_sources.insert(id.into(), "节点排期字段配置读取未完成，请重试".into());
    });
}

fn append_extra_targets(session: &Session, fingerprint: &str, session_id: &str, current_user: &str,
    team_members: Option<&BTreeMap<String, BTreeSet<String>>>,
    detail_names: &mut BTreeMap<(String, String), String>, detail_avatars: &mut BTreeMap<(String, String), String>,
    item_errors: &mut Vec<FailedItem>,
    out_targets: &mut Vec<Target>, fetched_extra: Vec<ExtraRead>, keep_closed: bool) {
    for (id, mut title, sources, cached_detail, nodes_result) in fetched_extra {
        let associated = sources.contains(people::ASSOCIATED_SOURCE_ID);
        let completed = cached_detail.as_ref().is_some_and(|d| is_completed_or_aborted_detail(&d.data));
        let state_flow = cached_detail.as_ref().is_some_and(|d| is_state_flow_detail(&d.data));
        if associated {
            if let Some(item) = &cached_detail {
                if state_flow || !nodes_result.as_ref().is_ok_and(|nodes| !nodes.is_empty()) {
                    out_targets.push(associated_item_target(session, fingerprint, &id, &title, &sources, item));
                    if state_flow || (completed && nodes_result.is_ok()) { continue; }
                }
            }
        }
        let nodes = match nodes_result {
            Ok(nodes) if !nodes.is_empty() => nodes,
            empty_or_err => {
                let detail = cached_detail;
                if state_flow || (completed && !associated) {
                    continue;
                }
                if let Some(d) = &detail {
                    if title.trim().is_empty() {
                        title = txt(&d.data["work_item_attribute"]["work_item_name"]);
                    }
                }
                let message = if empty_or_err.is_ok() {
                    "未取得该事项的节点排期，请重试"
                } else {
                    "节点读取未完成，请重试"
                };
                item_errors.push(FailedItem {
                    project: id.project_key.unwrap_or_default(),
                    r#type: id.work_item_type_key.unwrap_or_default(),
                    item: id.work_item_id,
                    title,
                    sources: sources.into_iter().collect(),
                    message: message.into(),
                });
                continue;
            }
        };
        let detail = cached_detail;
        if state_flow || (completed && !associated && !keep_closed) {
            continue;
        }
        let project = id.project_key.as_deref().unwrap_or_default();
        let kind = id.work_item_type_key.as_deref().unwrap_or_default();
        let team_only = team_members.is_some();
        if (team_only || associated) && detail.is_none() {
            item_errors.push(FailedItem { project: project.into(), r#type: kind.into(), item: id.work_item_id.clone(),
                title: title.clone(), sources: sources.iter().cloned().collect(), message: "事项详情尚未取得".into() });
            continue;
        }
        if let Some(detail) = &detail {
            if title.trim().is_empty() {
                title = txt(&detail.data["work_item_attribute"]["work_item_name"]);
            }
            record_detail_people(project, &detail.data, detail_names, detail_avatars);
        }
        let item_url = detail
            .as_ref()
            .and_then(|d| crate::workflow::item_url(&session.config.endpoint, &id, &d.data));
        let related_projects = detail.as_ref().map(|detail| crate::catalog::related_projects(&detail.data));
        let nodes_incomplete = nodes.iter().any(node_data_incomplete);
        let mut temp = Vec::new();
        for (node_order, node) in nodes.into_iter().enumerate() {
            build_targets_with_order(
                &mut temp,
                session_id,
                fingerprint,
                current_user,
                &id,
                if title.is_empty() {
                    &id.work_item_id
                } else {
                    &title
                },
                &sources,
                &node,
                node_order,
            );
        }
        let has_incomplete_target = temp.iter().any(incomplete_target);
        if completed {
            temp.retain(|target| !target.baseline.start.is_empty() || !target.baseline.end.is_empty());
        }
        if associated && !temp.iter().any(|target| !target.owners.is_empty() ||
            !target.baseline.start.is_empty() || !target.baseline.end.is_empty()) {
            if let Some(item) = &detail {
                out_targets.push(associated_item_target(session, fingerprint, &id, &title, &sources, item));
            }
        }
        if let Some(members) = team_members.and_then(|members| members.get(project)) {
            // 补查只提供当前节点。已流转或未来节点的真实排期由日期查询返回。
            temp.retain(|target| target.node_status == "doing");
            if !has_incomplete_target && !nodes_incomplete && !temp.iter().any(|target| {
                target.owners.iter().any(|owner| {
                    owner.id != current_user && members.contains(&owner.id)
                })
            }) {
                continue;
            }
        }
        for mut target in temp {
            target.item_url = item_url.clone();
            target.item_closed = detail.as_ref().map(|_| completed);
            target.related_projects.clone_from(&related_projects);
            target.node_started_at_ms = detail.as_ref().and_then(|d| current_node_started_at(&d.data, &target.identity.node));
            if team_only || associated {
                target.people_only = true;
                target.read_only_reason.get_or_insert_with(|| if associated {
                    "关联需求排期，仅供查看".into()
                } else {
                    "人员排期补充事项，仅供查看".into()
                });
            }
            out_targets.push(target);
        }
        if nodes_incomplete || has_incomplete_target {
            item_errors.push(FailedItem {
                project: id.project_key.clone().unwrap_or_default(),
                r#type: id.work_item_type_key.clone().unwrap_or_default(),
                item: id.work_item_id.clone(),
                title: title.clone(),
                sources: sources.iter().cloned().collect(),
                message: "部分节点身份或排期数据不完整，仅显示可确认内容".into(),
            });
        }
    }
}

fn ensure_target_sources_in_view(
    session: &Session,
    view_sources: &mut Vec<SourceStatus>,
    targets: &[Target],
    item_errors: &[FailedItem],
    failed_sources: &BTreeMap<String, String>,
) {
    let tables = session.config.source_tables().unwrap_or_default();
    let mut seen: BTreeSet<String> = view_sources.iter().map(|s| s.id.clone()).collect();
    let item_failure_sources: BTreeSet<_> = item_errors.iter().flat_map(|item| &item.sources).collect();
    let all_sids = targets
        .iter()
        .flat_map(|t| t.sources.iter())
        .chain(item_failure_sources.iter().copied())
        .chain(failed_sources.keys());
    for sid in all_sids {
        if !seen.insert(sid.clone()) {
            continue;
        }
        let name = if sid == people::SOURCE_ID { "人员当前事项".into() }
        else if sid == people::ASSOCIATED_SOURCE_ID { "人员排期关联需求".into() }
        else { tables
            .iter()
            .find(|t| &t.id == sid)
            .and_then(|t| t.display_name.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| sid.clone()) };
        view_sources.push(SourceStatus {
            id: sid.clone(),
            name,
            complete: true,
            error: None,
            pages: 1,
        });
    }
    for source in view_sources.iter_mut() {
        if item_failure_sources.contains(&source.id) {
            source.complete = false;
        }
        if let Some(err) = failed_sources.get(&source.id) {
            source.complete = false;
            source.error = Some(err.clone());
        }
    }
}

async fn backfill_missing_people_remote(
    session: &Session,
    client: &dyn TodoSource,
    view: &mut LoadResult,
    detail_names: &mut BTreeMap<(String, String), String>,
    detail_avatars: &mut BTreeMap<(String, String), String>,
    independent: bool,
) {
    if independent {
        view.people = schedule_people(&view.targets);
        return;
    }
    let current_known = !view.current_user.trim().is_empty()
        && !needs_real_name(&view.current_user, &view.current_user_name);
    let mut missing_keys = BTreeSet::new();
    for target in &view.targets {
        if let Some(owner) = target
            .identity
            .owner
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if owner == view.current_user {
                if !current_known {
                    missing_keys.insert(owner.to_owned());
                }
            } else {
                let owner_has_avatar = target
                    .owners
                    .iter()
                    .any(|p| p.id == owner && p.avatar.is_some());
                if needs_real_name(owner, &target.owner_name) || !owner_has_avatar {
                    missing_keys.insert(owner.to_owned());
                }
            }
        }
        for person in &target.owners {
            let id = person.id.trim();
            if id.is_empty() {
                continue;
            }
            if id == view.current_user {
                if !current_known {
                    missing_keys.insert(id.to_owned());
                }
                continue;
            }
            if needs_real_name(id, &person.name) || person.avatar.is_none() {
                missing_keys.insert(id.to_owned());
            }
        }
    }
    if missing_keys.is_empty() {
        view.people = schedule_people(&view.targets);
        return;
    }
    let keys_vec: Vec<String> = missing_keys.into_iter().collect();
    let mut learned_names = BTreeMap::new();
    let mut learned_avatars = BTreeMap::new();
    let mut batches = stream::iter(keys_vec.chunks(50)).map(|chunk| async move {
        let args = json!({ "user_keys": chunk });
        client.call_tool("search_user_info", args.as_object().unwrap()).await
    }).buffer_unordered(4);
    while let Some(result) = batches.next().await {
        if let Ok(payload) = result {
            if let Ok(value) = parse_tool_json("search_user_info", &payload) {
                if let Some(users) = value.as_array() {
                    for u in users {
                        let key = txt(&u["user_key"]);
                        if key.trim().is_empty() {
                            continue;
                        }
                        let name = user_name(u);
                        if !needs_real_name(&key, &name) {
                            learned_names.insert(key.clone(), name);
                        }
                        if let Some(av) = user_avatar(u) {
                            learned_avatars.insert(key, av);
                        }
                    }
                }
            }
        }
    }
    if !view.current_user.is_empty() {
        if needs_real_name(&view.current_user, &view.current_user_name) {
            if let Some(name) = learned_names.get(&view.current_user) {
                view.current_user_name = name.clone();
            }
        }
        if view.current_user_avatar.is_none() {
            if let Some(av) = learned_avatars.get(&view.current_user) {
                view.current_user_avatar = Some(av.clone());
            }
        }
    }
    let mut per_project_learned: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for target in &mut view.targets {
        let project = target.identity.project.trim().to_owned();
        let owner_id = target
            .identity
            .owner
            .as_deref()
            .or_else(|| target.owners.first().map(|p| p.id.as_str()))
            .map(str::to_owned);
        if let Some(oid) = owner_id {
            if needs_real_name(&oid, &target.owner_name) {
                if let Some(real_name) = learned_names.get(&oid) {
                    target.owner_name = real_name.clone();
                }
            }
            if !project.is_empty() {
                if let Some(real_name) = learned_names.get(&oid) {
                    detail_names.insert((project.clone(), oid.clone()), real_name.clone());
                    per_project_learned
                        .entry(project.clone())
                        .or_default()
                        .insert(oid.clone(), real_name.clone());
                }
                if let Some(av) = learned_avatars.get(&oid) {
                    detail_avatars.insert((project.clone(), oid), av.clone());
                }
            }
        }
        for person in &mut target.owners {
            if needs_real_name(&person.id, &person.name) {
                if let Some(real_name) = learned_names.get(&person.id) {
                    person.name = real_name.clone();
                }
            }
            if person.avatar.is_none() {
                if let Some(av) = learned_avatars.get(&person.id) {
                    person.avatar = Some(av.clone());
                }
            }
            if !project.is_empty() {
                if let Some(real_name) = learned_names.get(&person.id) {
                    detail_names.insert((project.clone(), person.id.clone()), real_name.clone());
                    per_project_learned
                        .entry(project.clone())
                        .or_default()
                        .insert(person.id.clone(), real_name.clone());
                }
                if let Some(av) = learned_avatars.get(&person.id) {
                    detail_avatars.insert((project.clone(), person.id.clone()), av.clone());
                }
            }
        }
    }
    view.people = schedule_people(&view.targets);
    if let Some(context) = crate::creation::account_context_for_key(session, &view.current_user) {
        for (project, learned) in per_project_learned {
            if learned.is_empty() {
                continue;
            }
            let mut existing = session
                .store
                .creation_people(&context, &project)
                .unwrap_or_default();
            for (uid, real_name) in learned {
                existing.insert(uid, real_name);
            }
            let _ = session.store.save_creation_people(&context, &project, &existing);
        }
    }
}

fn incomplete_target(target: &Target) -> bool {
    target.unknown_owner || target.identity.node.trim().is_empty() || matches!(target.read_only_reason.as_deref(),
        Some("节点负责人或排期信息不完整，仅供查看" | "负责人排期数据不完整" | "负责人排期身份重复，请在飞书查看" | "排期日期格式无法确认" | "负责人身份不明，排期仅供查看"))
}

fn normalized_node_status(node: &Value) -> String {
    detail::text(&node["basic"]["status"])
        .or_else(|| detail::text(&node["status"]))
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

fn is_completed_node_status(status: &str) -> bool {
    !status.is_empty() && status != "doing" && status != "not_started"
}

fn personal_schedule_rows(node: &Value) -> &Value {
    let personal = &node["assignee_schedule_list"];
    if normalized_node_status(node) == "finished"
        && node.pointer("/assignees/owners").and_then(Value::as_array).is_some_and(Vec::is_empty)
        && personal.as_array().is_some_and(|rows| {
            matches!(rows.as_slice(), [row] if row.get("assignee") == Some(&Value::Null)
                && dates(&node["schedule"]).is_some_and(|node_dates| {
                    (!node_dates.start.is_empty() || !node_dates.end.is_empty())
                        && dates(&row["schedule_info"]).as_ref() == Some(&node_dates)
                }))
        })
    {
        // Feishu can include an anonymous schedule row for a finished node with no owners.
        return &Value::Null;
    }
    personal
}

fn node_data_incomplete(node: &Value) -> bool {
    if node_key(node).is_empty() { return true; }
    let status = normalized_node_status(node);
    let completed = is_completed_node_status(&status);
    let empty_vec = Vec::new();
    let owners = match node.pointer("/assignees/owners") {
        Some(Value::Array(arr)) => arr,
        None | Some(Value::Null) if completed => &empty_vec,
        _ => return true,
    };
    if owners.iter().any(|owner| txt(&owner["user_key"]).trim().is_empty()) { return true; }
    match personal_schedule_rows(node) {
        Value::Null => dates(&node["schedule"]).is_none(),
        Value::Array(rows) if rows.is_empty() => dates(&node["schedule"]).is_none(),
        Value::Array(rows) => {
            let mut seen = BTreeMap::new();
            for row in rows {
                let owner = txt(&row["assignee"]["user_key"]);
                if owner.trim().is_empty()
                    || (!completed && !owners.iter().any(|candidate| txt(&candidate["user_key"]) == owner))
                    || dates(&row["schedule_info"]).is_none()
                {
                    return true;
                }
                if let Some(previous) = seen.insert(owner, row) {
                    if previous != row { return true; }
                }
            }
            false
        },
        _ => true,
    }
}

fn short_id(id: &str) -> String {
    id.chars()
        .rev()
        .take(6)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

fn needs_real_name(id: &str, name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.is_empty()
        || trimmed == id
        || (id.chars().count() >= 6 && trimmed == short_id(id))
        || (trimmed.len() >= 6 && trimmed.chars().all(|c| c.is_ascii_digit()))
}

fn collect_detail_people(
    value: &Value,
    names: &mut BTreeMap<String, String>,
    avatars: &mut BTreeMap<String, String>,
) {
    fn visit(
        value: &Value,
        names: &mut BTreeMap<String, String>,
        avatars: &mut BTreeMap<String, String>,
        person: bool,
        role: bool,
    ) {
        match value {
            Value::Array(values) => {
                for v in values {
                    visit(v, names, avatars, person, role);
                }
            }
            Value::Object(object) => {
                let id = object
                    .get("user_key")
                    .or_else(|| {
                        (person || object.contains_key("email"))
                            .then(|| object.get("key"))
                            .flatten()
                    })
                    .map(txt)
                    .unwrap_or_default();
                if !id.trim().is_empty() {
                    let name = ["name_cn", "name", "username"]
                        .iter()
                        .filter_map(|k| object.get(*k))
                        .map(txt)
                        .find(|s| !needs_real_name(&id, s))
                        .unwrap_or_default();
                    if !name.is_empty() {
                        names.entry(id.clone()).or_insert(name);
                    }
                    if let Some(avatar) = user_avatar(value) {
                        avatars.entry(id).or_insert(avatar);
                    }
                }
                for (key, child) in object {
                    visit(
                        child,
                        names,
                        avatars,
                        key == "owners" || key == "user_details" || (role && key == "members"),
                        key == "role_members",
                    );
                }
            }
            _ => {}
        }
    }
    visit(value, names, avatars, false, false);
}

fn record_detail_people(
    project: &str,
    data: &Value,
    detail_names: &mut BTreeMap<(String, String), String>,
    detail_avatars: &mut BTreeMap<(String, String), String>,
) {
    if project.trim().is_empty() {
        return;
    }
    let mut names = BTreeMap::new();
    let mut avatars = BTreeMap::new();
    collect_detail_people(data, &mut names, &mut avatars);
    for (uid, name) in names {
        detail_names
            .entry((project.to_owned(), uid))
            .or_insert(name);
    }
    for (uid, avatar) in avatars {
        detail_avatars
            .entry((project.to_owned(), uid))
            .or_insert(avatar);
    }
}

#[cfg(test)]
fn finish_person_names(session: &Session, current: &str, targets: &mut [Target]) {
    finish_person_names_with_details(
        session,
        current,
        "",
        None,
        &BTreeMap::new(),
        &BTreeMap::new(),
        targets,
    );
}

fn finish_person_names_with_details(
    session: &Session,
    current: &str,
    current_user_name: &str,
    current_user_avatar: Option<&str>,
    detail_names: &BTreeMap<(String, String), String>,
    detail_avatars: &BTreeMap<(String, String), String>,
    targets: &mut [Target],
) {
    let context = crate::creation::account_context_for_key(session, current);
    let mut observed: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut observed_avatars: BTreeMap<(String, String), String> = BTreeMap::new();
    for target in targets.iter() {
        if let Some(owner) = target.identity.owner.as_deref() {
            if !needs_real_name(owner, &target.owner_name) {
                observed
                    .entry((target.identity.project.clone(), owner.to_owned()))
                    .or_insert_with(|| target.owner_name.clone());
            }
        }
        for person in &target.owners {
            if !needs_real_name(&person.id, &person.name) {
                observed
                    .entry((target.identity.project.clone(), person.id.clone()))
                    .or_insert_with(|| person.name.clone());
            }
            if let Some(av) = person.avatar.as_ref().filter(|s| !s.trim().is_empty()) {
                observed_avatars
                    .entry((target.identity.project.clone(), person.id.clone()))
                    .or_insert_with(|| av.clone());
            }
        }
    }
    for (k, v) in detail_names {
        observed.entry(k.clone()).or_insert_with(|| v.clone());
    }
    for (k, v) in detail_avatars {
        observed_avatars.entry(k.clone()).or_insert_with(|| v.clone());
    }
    if let Some(target) = targets.iter().find(|target| !target.identity.connection.is_empty()) {
        for ScopedPerson { project, person, .. } in cache::known_people(session, &target.identity.connection, current) {
            let key = (project, person.id);
            if !needs_real_name(&key.1, &person.name) {
                observed.entry(key.clone()).or_insert(person.name);
            }
            if let Some(avatar) = person.avatar {
                observed_avatars.entry(key).or_insert(avatar);
            }
        }
    }
    let db_matches = session
        .store
        .path
        .as_ref()
        .is_none_or(|p| p == &session.config.db_path);
    let mut cached: BTreeMap<String, (BTreeMap<String, String>, BTreeMap<String, String>)> =
        BTreeMap::new();
    for target in targets {
        let (people_names, people_avatars) = cached
            .entry(target.identity.project.clone())
            .or_insert_with(|| {
                let mut names = context
                    .as_ref()
                    .and_then(|ctx| session.store.creation_people(ctx, &target.identity.project).ok())
                    .unwrap_or_default();
                let mut avatars = BTreeMap::new();
                if context.is_some() && db_matches && !target.identity.project.trim().is_empty() {
                    if let Ok(snapshots) =
                        session.store.creation_people_snapshots(&target.identity.project)
                    {
                        for snapshot in snapshots {
                            collect_detail_people(&snapshot, &mut names, &mut avatars);
                        }
                    }
                }
                (names, avatars)
            });
        let project = target.identity.project.clone();
        let resolve_name = |id: &str, name: &mut String| {
            if needs_real_name(id, name) {
                if !current.trim().is_empty()
                    && id == current
                    && !needs_real_name(current, current_user_name)
                {
                    *name = current_user_name.to_owned();
                } else if let Some(found) = observed
                    .get(&(project.clone(), id.to_owned()))
                    .or_else(|| people_names.get(id))
                    .filter(|cached| !needs_real_name(id, cached))
                {
                    *name = found.clone();
                } else {
                    *name = short_id(id);
                }
            }
        };
        if let Some(owner) = target
            .identity
            .owner
            .as_deref()
            .or_else(|| target.owners.first().map(|person| person.id.as_str()))
        {
            resolve_name(owner, &mut target.owner_name);
        }
        for person in &mut target.owners {
            resolve_name(&person.id, &mut person.name);
            if person.avatar.is_none() {
                if !current.trim().is_empty() && person.id == current && current_user_avatar.is_some() {
                    person.avatar = current_user_avatar.map(str::to_owned);
                } else if let Some(av) = observed_avatars
                    .get(&(project.clone(), person.id.clone()))
                    .or_else(|| people_avatars.get(&person.id))
                {
                    person.avatar = Some(av.clone());
                }
            }
        }
    }
}

async fn fetch_nodes(
    client: &dyn TodoSource,
    id: &WorkItemId,
    max_pages: u32,
) -> Result<Vec<Value>, BackendError> {
    let mut nodes = Vec::new();
    let mut seen = BTreeMap::new();
    let mut unidentified = HashSet::new();
    let mut pages = HashSet::new();
    for page in crate::config::page_numbers(max_pages) {
        let args = json!({"project_key":id.project_key,"work_item_type_key":id.work_item_type_key,"work_item_id":id.work_item_id,"page_num":page});
        let value = parse_tool_json(
            "get_node_detail",
            &client
                .call_tool("get_node_detail", args.as_object().unwrap())
                .await?,
        )?;
        let list = ["list", "detail", "nodes", "data"]
            .iter()
            .find_map(|k| value[*k].as_array())
            .ok_or_else(|| BackendError::parse("节点", "缺少节点列表"))?;
        if !list.is_empty() && !pages.insert(serde_json::to_string(list)?) {
            return Err(BackendError::parse("节点", "节点分页重复"));
        }
        let more = match value.get("pagination") {
            None | Some(Value::Null) if page == 1 => false,
            None | Some(Value::Null) => {
                return Err(BackendError::parse("节点", "续页缺少分页状态"))
            }
            Some(pagination) => pagination
                .get("has_more")
                .and_then(Value::as_bool)
                .ok_or_else(|| BackendError::parse("节点", "分页状态无效"))?,
        };
        for node in list {
            let key = node_key(node);
            if !key.is_empty() {
                if let Some(previous) = seen.get(&key) {
                    if previous != node { return Err(BackendError::parse("节点", "节点身份重复且内容冲突")); }
                    continue;
                }
                seen.insert(key, node.clone());
            } else if !unidentified.insert(serde_json::to_string(node)?) {
                continue;
            }
            nodes.push(node.clone());
        }
        if !more {
            return Ok(nodes);
        }
        if list.is_empty() {
            return Err(BackendError::parse("节点", "节点分页未取全"));
        }
    }
    Err(BackendError::parse("节点", "节点分页达到上限"))
}

async fn fetch_node_schedule_config(
    client: &dyn TodoSource,
    project: &str,
    kind: &str,
    max_pages: u32,
) -> Result<bool, BackendError> {
    let mut seen_pages = HashSet::new();
    for page in crate::config::page_numbers(max_pages) {
        let args = if page == 1 {
            json!({
                "project_key": project,
                "work_item_type": kind,
            })
        } else {
            json!({
                "project_key": project,
                "work_item_type": kind,
                "page_num": page,
            })
        };
        let value = parse_tool_json(
            "list_node_field_config",
            &client
                .call_tool("list_node_field_config", args.as_object().unwrap())
                .await?,
        )?;
        let list = value["list"]
            .as_array()
            .ok_or_else(|| BackendError::parse("list_node_field_config", "缺少字段配置列表"))?;
        if list
            .iter()
            .any(|field| field["field_key"] == "schedule" || field["field_type"] == "schedule")
        {
            return Ok(true);
        }
        if !list.is_empty() && !seen_pages.insert(serde_json::to_string(list)?) {
            return Err(BackendError::parse("list_node_field_config", "字段配置分页重复"));
        }
        let more = match value.get("pagination") {
            None | Some(Value::Null) if page == 1 => false,
            None | Some(Value::Null) => {
                return Err(BackendError::parse("list_node_field_config", "续页缺少分页状态"))
            }
            Some(pagination) => match pagination.get("has_more") {
                None | Some(Value::Null) if page == 1 => false,
                Some(v) => v
                    .as_bool()
                    .ok_or_else(|| BackendError::parse("list_node_field_config", "分页状态无效"))?,
                None => {
                    return Err(BackendError::parse("list_node_field_config", "续页缺少分页状态"))
                }
            },
        };
        if !more {
            return Ok(false);
        }
        if list.is_empty() {
            return Err(BackendError::parse("list_node_field_config", "字段配置分页未取全"));
        }
    }
    Err(BackendError::parse("list_node_field_config", "字段配置分页达到上限"))
}

fn has_complete_schedule_dates(dates: &Dates) -> bool {
    !dates.start.trim().is_empty() && !dates.end.trim().is_empty()
}

fn is_schedule_field_key(key: &str) -> bool {
    matches!(
        key.trim(),
        "schedule"
            | "estimate_start_date"
            | "estimate_end_date"
            | "estimate_start_time"
            | "estimate_finish_time"
    )
}

fn collect_schedule_requirements<'a>(
    rows: &'a [Value],
    inherited_constraints: &[&'a Vec<Value>],
    matches_owner: &mut bool,
    target_owner: Option<&str>,
) {
    for row in rows {
        let Some(obj) = row.as_object() else {
            continue;
        };
        if obj.get("finished").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let mut constraints = inherited_constraints.to_vec();
        if let Some(owners) = obj
            .get("not_finished_owner")
            .and_then(Value::as_array)
            .filter(|arr| !arr.is_empty())
        {
            constraints.push(owners);
        }
        let is_sched = ["field_key", "key", "field_type", "field_type_key"]
            .into_iter()
            .filter_map(|k| obj.get(k).and_then(Value::as_str))
            .any(is_schedule_field_key);
        if is_sched {
            let allowed = match target_owner.map(str::trim).filter(|s| !s.is_empty()) {
                Some(uid) => constraints.iter().all(|owner_list| {
                    owner_list
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|o| o.trim() == uid)
                }),
                None => true,
            };
            if allowed {
                *matches_owner = true;
            }
        }
        if let Some(children) = obj.get("sub_field").and_then(Value::as_array) {
            collect_schedule_requirements(children, &constraints, matches_owner, target_owner);
        }
    }
}

fn node_requires_schedule(required: &Value, target_owner: Option<&str>) -> bool {
    let mut matches_owner = false;
    for container in ["node_fields", "form_items"] {
        if let Some(rows) = required.get(container).and_then(Value::as_array) {
            collect_schedule_requirements(rows, &[], &mut matches_owner, target_owner);
        } else if let Some(rows) = required
            .get("data")
            .and_then(|d| d.get(container))
            .and_then(Value::as_array)
        {
            collect_schedule_requirements(rows, &[], &mut matches_owner, target_owner);
        }
    }
    matches_owner
}

async fn fetch_transition_required(
    client: &dyn TodoSource,
    project: &str,
    kind: &str,
    item: &str,
    node: &str,
) -> Option<Value> {
    let args = json!({
        "project_key": project,
        "work_item_type_key": kind,
        "work_item_id": item,
        "state_key": node,
        "mode": "unfinished",
    });
    let payload = client
        .call_tool(
            crate::mcp::feishu::TOOL_GET_TRANSITION_REQUIRED,
            args.as_object().unwrap(),
        )
        .await
        .ok()?;
    let value = parse_tool_json(crate::mcp::feishu::TOOL_GET_TRANSITION_REQUIRED, &payload).ok()?;
    let obj = value.as_object()?;
    if obj.is_empty() {
        return Some(value);
    }
    let has_valid_container = ["node_fields", "form_items"]
        .into_iter()
        .any(|k| obj.get(k).is_some_and(Value::is_array))
        || obj
            .get("data")
            .and_then(Value::as_object)
            .is_some_and(|d| {
                ["node_fields", "form_items"]
                    .into_iter()
                    .any(|k| d.get(k).is_some_and(Value::is_array))
            });
    if !has_valid_container {
        return None;
    }
    Some(value)
}

async fn resolve_schedule_required_remote(
    client: &dyn TodoSource,
    targets: &mut [Target],
    schedule_configs: &BTreeMap<(String, String), Result<bool, ()>>,
    cache: &mut BTreeMap<(String, String, String, String), Option<Value>>,
) {
    let mut pending_keys = Vec::new();
    let mut seen = HashSet::new();
    for target in targets.iter() {
        if target.source_aggregate
            || target.node_status != "doing"
            || has_complete_schedule_dates(&target.baseline)
        {
            continue;
        }
        let project = target.identity.project.trim();
        let kind = target.identity.r#type.trim();
        let item = target.identity.item.trim();
        let node = target.identity.node.trim();
        if project.is_empty() || kind.is_empty() || item.is_empty() || node.is_empty() {
            continue;
        }
        if !matches!(
            schedule_configs.get(&(project.to_owned(), kind.to_owned())),
            Some(Ok(true))
        ) {
            continue;
        }
        let key = (
            project.to_owned(),
            kind.to_owned(),
            item.to_owned(),
            node.to_owned(),
        );
        if !cache.contains_key(&key) && seen.insert(key.clone()) {
            pending_keys.push(key);
        }
    }
    if !pending_keys.is_empty() {
        let fetched = stream::iter(pending_keys)
            .map(|key| async move {
                let val = fetch_transition_required(client, &key.0, &key.1, &key.2, &key.3).await;
                (key, val)
            })
            .buffered(4)
            .collect::<Vec<_>>()
            .await;
        for (key, val) in fetched {
            cache.insert(key, val);
        }
    }
    for target in targets.iter_mut() {
        if target.source_aggregate {
            continue;
        }
        if target.node_status != "doing" {
            target.schedule_required = false;
            continue;
        }
        if has_complete_schedule_dates(&target.baseline) {
            target.schedule_required = true;
            continue;
        }
        let project = target.identity.project.trim();
        let kind = target.identity.r#type.trim();
        let item = target.identity.item.trim();
        let node = target.identity.node.trim();
        if project.is_empty() || kind.is_empty() || item.is_empty() || node.is_empty() {
            continue;
        }
        match schedule_configs.get(&(project.to_owned(), kind.to_owned())) {
            Some(Ok(false)) => {
                target.schedule_required = false;
            }
            Some(Ok(true)) => {
                let key = (
                    project.to_owned(),
                    kind.to_owned(),
                    item.to_owned(),
                    node.to_owned(),
                );
                if let Some(Some(req_val)) = cache.get(&key) {
                    target.schedule_required =
                        node_requires_schedule(req_val, target.identity.owner.as_deref());
                } else {
                    target.schedule_required = true;
                }
            }
            _ => {
                target.schedule_required = true;
            }
        }
    }
}

fn node_key(node: &Value) -> String {
    let basic = detail::text(&node["basic"]["node_key"]).filter(|key| !key.trim().is_empty());
    let direct = detail::text(&node["node_key"]).filter(|key| !key.trim().is_empty());
    if basic.as_ref().zip(direct.as_ref()).is_some_and(|(a, b)| a != b) { return String::new(); }
    basic.or(direct).unwrap_or_default()
}

/// Only the same current node's actual entry time is a dwell-time baseline.
/// Planned dates and item update times describe different business events.
fn current_node_started_at(data: &Value, node: &str) -> Option<i64> {
    if node.is_empty() { return None; }
    let mut matches = data["work_item_current_node"].as_array()?.iter()
        .filter(|row| detail::text(&row["id"]).as_deref() == Some(node));
    let row = matches.next()?;
    if matches.next().is_some() { return None; }
    DateTime::parse_from_rfc3339(row["actual_begin_time"].as_str()?).ok()
        .map(|time| time.timestamp_millis()).filter(|time| *time > 0)
}

#[cfg(test)]
fn build_targets(
    out: &mut Vec<Target>,
    sid: &str,
    connection: &str,
    current: &str,
    id: &WorkItemId,
    title: &str,
    sources: &BTreeSet<String>,
    node: &Value,
) {
    build_targets_with_order(out, sid, connection, current, id, title, sources, node, 0);
}

#[allow(clippy::too_many_arguments)]
fn build_targets_with_order(
    out: &mut Vec<Target>,
    sid: &str,
    connection: &str,
    current: &str,
    id: &WorkItemId,
    title: &str,
    sources: &BTreeSet<String>,
    node: &Value,
    node_order: usize,
) {
    let key = node_key(node);
    let status = normalized_node_status(node);
    let declared_owners = node["assignees"]["owners"].as_array();
    let owners = declared_owners.map(Vec::as_slice).unwrap_or_default();
    let confirmed_owner_keys: HashSet<_> = owners
        .iter()
        .filter_map(|owner| detail::text(&owner["user_key"]).filter(|key| !key.trim().is_empty()))
        .collect();
    let owners_complete = declared_owners.is_some() && owners.iter().all(|owner| {
        detail::text(&owner["user_key"]).is_some_and(|key| !key.trim().is_empty())
    });
    let personal_rows = personal_schedule_rows(node);
    let personal = personal_rows.as_array();
    let invalid_personal = !personal_rows.is_null() && !personal_rows.is_array();
    let mut rows: Vec<(Option<String>, String, Option<String>, &Value)> = match personal {
        Some(rows) if !rows.is_empty() => rows
            .iter()
            .enumerate()
            .filter(|(index, row)| !rows[..*index].contains(row))
            .map(|(_, row)| row)
            .map(|r| {
                let owner = detail::text(&r["assignee"]["user_key"]);
                let mut name = user_name(&r["assignee"]);
                let mut avatar = user_avatar(&r["assignee"]);
                if let Some(key) = owner.as_ref() {
                    if needs_real_name(key, &name) {
                        if let Some(real_name) = owners
                            .iter()
                            .filter(|candidate| detail::text(&candidate["user_key"]).as_ref() == Some(key))
                            .map(user_name)
                            .find(|candidate| !needs_real_name(key, candidate))
                        {
                            name = real_name;
                        } else if name == *key {
                            name.clear();
                        }
                    }
                    if avatar.is_none() {
                        avatar = owners.iter()
                            .filter(|candidate| detail::text(&candidate["user_key"]).as_ref() == Some(key))
                            .find_map(user_avatar);
                    }
                }
                (
                    owner,
                    name,
                    avatar,
                    &r["schedule_info"],
                )
            })
            .collect(),
        _ => vec![(
            None,
            owners.iter().find(|o| detail::text(&o["user_key"]).is_some())
                .map(user_name).unwrap_or_default(),
            owners.iter().find(|o| detail::text(&o["user_key"]).is_some())
                .and_then(user_avatar),
            &node["schedule"],
        )],
    };
    if personal.is_some_and(|p| !p.is_empty()) && owners_complete {
        for owner_obj in owners {
            if let Some(owner_key) = detail::text(&owner_obj["user_key"]).filter(|k| !k.trim().is_empty()) {
                if !rows.iter().any(|(existing, _, _, _)| existing.as_deref() == Some(owner_key.as_str())) {
                    rows.push((
                        Some(owner_key),
                        user_name(owner_obj),
                        user_avatar(owner_obj),
                        &Value::Null,
                    ));
                }
            }
        }
    }
    let mut owner_counts = BTreeMap::new();
    for (owner, _, _, _) in &rows {
        if let Some(owner) = owner {
            *owner_counts.entry(owner.clone()).or_insert(0usize) += 1;
        }
    }
    let mut emitted_owners = HashSet::new();
    for (owner, name, avatar, value) in rows {
        let unconfirmed_owner = owner.as_ref().is_some_and(|key| !confirmed_owner_keys.contains(key));
        // A personal schedule may outlive its node assignment.
        if unconfirmed_owner && owners_complete {
            continue;
        }
        if owner.as_ref().is_some_and(|owner| !emitted_owners.insert(owner.clone())) { continue; }
        let (owner, name, avatar) = if unconfirmed_owner {
            (None, String::new(), None)
        } else {
            (owner, name, avatar)
        };
        let parsed = dates(value);
        let baseline = parsed.clone().unwrap_or_else(|| Dates {
            start: value
                .get("estimate_start_time")
                .and_then(date)
                .unwrap_or_default(),
            end: value
                .get("estimate_finish_time")
                .and_then(date)
                .unwrap_or_default(),
        });
        let sole =
            !current.is_empty() && owners.len() == 1 && txt(&owners[0]["user_key"]) == current;
        let reason = if current.is_empty() {
            Some("未能确认当前飞书账号")
        } else if key.is_empty() {
            Some("未能确认节点身份，排期仅供查看")
        } else if invalid_personal {
            Some("负责人排期数据不完整")
        } else if owner
            .as_ref()
            .is_some_and(|o| owner_counts.get(o).copied().unwrap_or(0) > 1)
        {
            Some("负责人排期身份重复，请在飞书查看")
        } else if parsed.is_none() {
            Some("排期日期格式无法确认")
        } else if unconfirmed_owner {
            Some("负责人身份不明，排期仅供查看")
        } else if status == "not_started" {
            Some("当前连接尚未验证此状态的排期写入")
        } else if status != "doing" {
            if status.is_empty() {
                Some("节点已完成或状态不明")
            } else {
                Some("该节点已流转完成，排期仅供查看")
            }
        } else if owner.is_none() && personal.is_some_and(|p| !p.is_empty()) {
            Some("负责人身份不明，排期仅供查看")
        } else if owner.is_none() && owners.is_empty() {
            Some("节点无人负责，排期仅供查看")
        } else if owner.is_none() && owners.iter().all(|o| detail::text(&o["user_key"]).is_none()) {
            Some("负责人身份不明，排期仅供查看")
        } else if owner.is_none() && !sole {
            Some("仅可编辑明确属于自己的排期")
        } else if node_data_incomplete(node) {
            Some("节点负责人或排期信息不完整，仅供查看")
        } else if owner.as_deref().is_some_and(|o| o == current)
            || (owner.is_none() && sole && personal.is_none_or(|p| p.is_empty()))
        {
            None
        } else {
            Some("仅可编辑明确属于自己的排期")
        };
        let scope = if personal.is_some_and(|p| !p.is_empty()) {
            "personal"
        } else {
            "node"
        };
        let id_string = format!("{sid}:{}", out.len());
        let people = if scope == "personal" {
            owner
                .as_ref()
                .map(|key| {
                    vec![Person {
                        id: key.clone(),
                        name: if name.is_empty() {
                            key.clone()
                        } else {
                            name.clone()
                        },
                        avatar: avatar.clone(),
                    }]
                })
                .unwrap_or_default()
        } else {
            owners
                .iter()
                .filter_map(|o| {
                    let key = detail::text(&o["user_key"])?;
                    let name = user_name(o);
                    Some(Person {
                        name: if name.is_empty() { key.clone() } else { name },
                        id: key,
                        avatar: user_avatar(o),
                    })
                })
                .collect()
        };
        out.push(Target {
            id: id_string,
            node_id: key.clone(),
            identity: Identity {
                connection: connection.into(),
                project: id.project_key.clone().unwrap_or_default(),
                r#type: id.work_item_type_key.clone().unwrap_or_default(),
                item: id.work_item_id.clone(),
                node: key.clone(),
                scope: scope.into(),
                owner: owner.clone(),
            },
            title: title.into(),
            node_name: txt(&node["basic"]["name"]),
            node_status: status.clone(),
            item_closed: None,
            node_started_at_ms: None,
            node_order,
            schedule_required: status == "doing",
            owner_name: if name.is_empty() {
                owner.unwrap_or_default()
            } else {
                name
            },
            owners: people,
            unknown_owner: unconfirmed_owner
                || (scope == "node" && owners.iter().any(|o| detail::text(&o["user_key"]).is_none())),
            item_url: None,
            related_projects: None,
            sources: sources.iter().cloned().collect(),
            baseline,
            read_only_reason: reason.map(str::to_owned),
            source_aggregate: false,
            people_only: false,
            cache_kind: "node", start_state: "unknown", end_state: "unknown", fetched_at_ms: None,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dwell_time_uses_only_same_current_nodes_actual_begin_time() {
        let data = json!({"work_item_current_node":[
            {"id":"a", "actual_begin_time":"2026-11-16T14:15:54+08:00"},
            {"id":"b", "estimated_start_time":"2026-11-01T00:00:00+08:00"}
        ]});
        assert_eq!(current_node_started_at(&data, "a"), Some(1794809754000));
        assert_eq!(current_node_started_at(&data, "b"), None);
        assert_eq!(current_node_started_at(&data, "missing"), None);
        assert_eq!(current_node_started_at(&data, ""), None);
        for time in [json!(null), json!("invalid"), json!("1970-01-01T00:00:00Z")] {
            assert_eq!(current_node_started_at(&json!({"work_item_current_node":[{"id":"a","actual_begin_time":time}]}), "a"), None);
        }
        let mut duplicate = data;
        let first = duplicate["work_item_current_node"][0].clone();
        duplicate["work_item_current_node"].as_array_mut().unwrap().push(first);
        assert_eq!(current_node_started_at(&duplicate, "a"), None);
    }
    include!("schedule/clear_tests.rs");

    #[test]
    fn target_reports_unknown_owners_and_preserves_specific_errors() {
        let id = WorkItemId { project_key: Some("p".into()), work_item_type_key: Some("t".into()), work_item_id: "i".into() };
        let make = |node: Value| {
            let mut out = Vec::new();
            build_targets(&mut out, "s", "c", "me", &id, "title", &BTreeSet::new(), &node);
            out.remove(0)
        };
        let base = json!({"basic":{"node_key":"n","status":"doing"},"assignees":{"owners":[]},"schedule":{"estimate_start_time":null,"estimate_finish_time":null}});
        assert_eq!(make(base.clone()).read_only_reason.as_deref(), Some("节点无人负责，排期仅供查看"));
        let mut personal = base.clone();
        personal["assignee_schedule_list"] = json!([{"assignee":{},"schedule_info":{"estimate_start_time":null,"estimate_finish_time":null}}]);
        assert_eq!(make(personal.clone()).read_only_reason.as_deref(), Some("负责人身份不明，排期仅供查看"));
        personal["basic"]["node_key"] = json!("");
        assert_eq!(make(personal).read_only_reason.as_deref(), Some("未能确认节点身份，排期仅供查看"));
        let mut mixed = base;
        mixed["assignees"]["owners"] = json!([{"user_key":"me","name":"本人"},{"name":"未知"}]);
        let target = make(mixed);
        assert!(target.unknown_owner);
        assert_eq!(target.owners.len(), 1);
        assert_eq!(target.read_only_reason.as_deref(), Some("仅可编辑明确属于自己的排期"));
        assert_eq!(serde_json::to_value(target).unwrap()["unknown_owner"], true);
    }
    use crate::mcp::{ConnectionInfo, ToolResultPayload};
    use async_trait::async_trait;
    use serde_json::Map;
    use std::sync::{
        atomic::{AtomicBool, AtomicUsize},
        Arc, Mutex,
    };

    struct Fake {
        calls: Mutex<Vec<(String, Value)>>,
        fail_detail: AtomicBool,
        partial_page: AtomicBool,
        receipts: Mutex<Vec<ToolResultPayload>>,
    }
    #[async_trait]
    impl TodoSource for Arc<Fake> {
        async fn describe(&self) -> Result<ConnectionInfo, BackendError> {
            unreachable!()
        }
        async fn close(&mut self) {}
        async fn call_tool(
            &self,
            tool: &str,
            args: &Map<String, Value>,
        ) -> Result<ToolResultPayload, BackendError> {
            crate::mcp::record_schedule_rpc();
            self.calls
                .lock()
                .unwrap()
                .push((tool.into(), Value::Object(args.clone())));
            let v = match tool {
                "search_user_info" => json!([{"user_key":"me","name_cn":"本人"}]),
                "search_project_info" => json!({"projects":[{"project_key":"p","name":"空间"}], "pagination":{"has_more":false}}),
                "list_workitem_types" => json!({"list":[{"type_key":"story"}]}),
                "list_schedule" => json!({
                    "user_workload_list":[{"user_info":{"userKey":"me","name":"本人"}, "tasks":[{
                        "entity_key":"3:1:node_state_0_1", "work_item_info":{"id":1,"name":"日历事项"},
                        "time":{"start":args["start_time"],"end":args["end_time"]}
                    }]}], "pagination":{"has_more":false}
                }),
                "list_todo" => {
                    if self.partial_page.load(Ordering::SeqCst) && args["page_num"] == 2 {
                        return Err(BackendError::parse("测试", "第二页失败"));
                    }
                    json!({"list":[{"project_key":"p","work_item_info":{"work_item_id":"1","work_item_type_key":"story","work_item_name":"测试事项"},"node_info":{"node_name":"开发"},"schedule":{"start_time":"1750000000000","end_time":""}}],"total":if self.partial_page.load(Ordering::SeqCst) {2} else {1}})
                }
                "get_workitem_brief" => {
                    if self.fail_detail.load(Ordering::SeqCst) {
                        return Err(BackendError::parse("测试", "离线失败"));
                    }
                    json!({"work_item_attribute":{"work_item_id":"1","owned_project":{"key":"p","simple_name":"example"},"work_item_type":{"key":"story"},"work_item_name":"测试事项"},"work_item_current_node":[{"id":"n1","actual_begin_time":"2026-11-16T14:15:54+08:00"}],"work_item_fields":[],"pagination":{"has_more":false}})
                }
                "get_node_detail" if self.fail_detail.load(Ordering::SeqCst) => return Err(BackendError::parse("测试", "节点失败")),
                "get_node_detail" => json!({"list":[
                    {"basic":{"node_key":"n1","name":"开发","status":"doing"},"assignees":{"owners":[{"user_key":"me","name":"本人"}]},"assignee_schedule_list":[{"assignee":{"user_key":"me","name":"本人"},"schedule_info":{"estimate_start_time":null,"estimate_finish_time":null}}],"schedule":{"estimate_start_time":1794499200000i64,"estimate_finish_time":1794499200000i64}},
                    {"basic":{"node_key":"n2","status":"not_started"},"assignees":{"owners":[{"user_key":"me","name":"本人"}]},"schedule":{"estimate_start_time":null,"estimate_finish_time":null}}
                ],"pagination":{"has_more":false}}),
                "list_node_field_config" => {
                    json!({"list":[{"field_key":"schedule","field_type":"schedule"}],"pagination":{"has_more":false}})
                }
                "get_transition_required" => {
                    json!({"node_fields":[{"field_key":"schedule"}]})
                }
                "update_node" => return Ok(self.receipts.lock().unwrap().remove(0)),
                _ => panic!("unexpected tool {tool}"),
            };
            Ok(ToolResultPayload::from_json(v))
        }
    }
    struct ReadScenario {
        fake: Arc<Fake>,
        pages: Vec<Value>,
        config: Option<Value>,
    }
    struct EmptyNodes(Arc<Fake>, bool);
    #[async_trait]
    impl TodoSource for EmptyNodes {
        async fn describe(&self) -> Result<ConnectionInfo, BackendError> { unreachable!() }
        async fn close(&mut self) {}
        async fn call_tool(&self, tool: &str, args: &Map<String, Value>) -> Result<ToolResultPayload, BackendError> {
            if tool == "get_node_detail" {
                crate::mcp::record_schedule_rpc();
                return Ok(ToolResultPayload::from_json(json!({"list":[],"pagination":{"has_more":false}})));
            }
            let mut result = self.0.call_tool(tool, args).await?;
            if self.1 && tool == "list_todo" { result.structured.as_mut().unwrap()["list"][0]["node_info"] = Value::Null; }
            Ok(result)
        }
    }
    #[async_trait]
    impl TodoSource for ReadScenario {
        async fn describe(&self) -> Result<ConnectionInfo, BackendError> { unreachable!() }
        async fn close(&mut self) {}
        async fn call_tool(&self, tool: &str, args: &Map<String, Value>) -> Result<ToolResultPayload, BackendError> {
            if tool == "list_node_field_config" || (tool == "list_todo" && !self.pages.is_empty()) {
                crate::mcp::record_schedule_rpc();
                self.fake.calls.lock().unwrap().push((tool.into(), Value::Object(args.clone())));
                if tool == "list_node_field_config" {
                    return self.config.clone().map(ToolResultPayload::from_json)
                        .ok_or_else(|| BackendError::parse("测试", "字段配置失败"));
                }
                let index = args["page_num"].as_u64().unwrap() as usize - 1;
                return Ok(ToolResultPayload::from_json(self.pages[index].clone()));
            }
            self.fake.call_tool(tool, args).await
        }
    }
    struct ErrorThenSuccess {
        fake: Arc<Fake>,
        error: Mutex<Option<BackendError>>,
    }
    #[async_trait]
    impl TodoSource for ErrorThenSuccess {
        async fn describe(&self) -> Result<ConnectionInfo, BackendError> { unreachable!() }
        async fn close(&mut self) {}
        async fn call_tool(&self, tool: &str, args: &Map<String, Value>) -> Result<ToolResultPayload, BackendError> {
            if tool == "update_node" {
                if let Some(error) = self.error.lock().unwrap().take() {
                    crate::mcp::record_schedule_rpc();
                    self.fake.calls.lock().unwrap().push((tool.into(), Value::Object(args.clone())));
                    return Err(error);
                }
            }
            self.fake.call_tool(tool, args).await
        }
    }
    fn fixture() -> (Session, std::path::PathBuf) {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "fstodo-planner-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let token = dir.join("token");
        std::fs::write(&token, "fixture-token").unwrap();
        let path = dir.join("config.toml");
        std::fs::write(&path, format!("token_env='FSTODO_TEST_PLANNER_ABSENT'\ntoken_file='{}'\n[[source]]\nid='a'\nkind='personal_todo'\naction='todo'\nenabled=true\n", token.to_string_lossy().replace('\\', "/"))).unwrap();
        (
            Session::open(crate::Config::load(Some(&path), Some(&dir.join("cache.db"))).unwrap())
                .unwrap(),
            dir,
        )
    }

    #[test]
    fn account_and_independent_todo_sources_can_be_in_flight_together() {
        struct ConcurrentReads(tokio::sync::Barrier);
        #[async_trait]
        impl TodoSource for ConcurrentReads {
            async fn describe(&self) -> Result<ConnectionInfo, BackendError> { unreachable!() }
            async fn close(&mut self) {}
            async fn call_tool(&self, tool: &str, _: &Map<String, Value>) -> Result<ToolResultPayload, BackendError> {
                tokio::time::timeout(std::time::Duration::from_secs(2), self.0.wait())
                    .await.expect("账号和两个待办来源应同时发出");
                let response = match tool {
                    "search_user_info" => json!([{"user_key":"me","name_cn":"测试人员"}]),
                    "list_todo" => json!({"list":[],"total":0}),
                    _ => panic!("意外的读取工具 {tool}"),
                };
                Ok(ToolResultPayload::from_json(response))
            }
        }
        let (mut session, dir) = fixture();
        let mut other = session.config.sources[0].clone();
        other.id = "b".into();
        session.config.sources.push(other);
        let installed = crate::remote::install_test_client(&session.config, &session.credential().unwrap(),
            Box::new(ConcurrentReads(tokio::sync::Barrier::new(3))));
        let plan = ScheduleSession::load(&session).unwrap();
        assert_eq!(plan.view.current_user, "me");
        assert!(plan.view.sources.iter().all(|s| s.complete && s.pages == 1));
        drop(installed);
        drop(session);
        std::fs::remove_dir_all(dir).unwrap();
    }
    // Write-path tests need a confirmed node target; local load deliberately cannot
    // infer these credentials and field capabilities from cached aggregate rows.
    fn writable_plan(session: &Session) -> ScheduleSession {
        let mut plan = ScheduleSession::load(session).unwrap();
        plan.view.targets.clear();
        let id = WorkItemId { project_key: Some("p".into()), work_item_type_key: Some("story".into()), work_item_id: "1".into() };
        let node = json!({"basic":{"node_key":"n1","name":"开发","status":"doing"},
            "assignees":{"owners":[{"user_key":"me","name":"本人"}]},
            "assignee_schedule_list":[{"assignee":{"user_key":"me","name":"本人"},"schedule_info":{"estimate_start_time":null,"estimate_finish_time":null}}]});
        build_targets(&mut plan.view.targets, &plan.view.session_id, "connection", "me", &id, "测试事项", &BTreeSet::from(["a".into()]), &node);
        plan
    }

    #[test]
    fn team_discovery_includes_personal_todos_and_reports_partial_pages() {
        struct PersonalTodos(Arc<Fake>);
        #[async_trait]
        impl TodoSource for PersonalTodos {
            async fn describe(&self) -> Result<ConnectionInfo, BackendError> { unreachable!() }
            async fn close(&mut self) {}
            async fn call_tool(&self, tool: &str, args: &Map<String, Value>) -> Result<ToolResultPayload, BackendError> {
                if tool == "list_workitem_types" {
                    return Ok(ToolResultPayload::from_json(json!({"list":[{"type_key":"issue"}]})));
                }
                self.0.call_tool(tool, args).await
            }
        }
        let (session, dir) = fixture();
        let fake = Arc::new(Fake { calls: Mutex::new(vec![]), fail_detail: AtomicBool::new(false), partial_page: AtomicBool::new(false), receipts: Mutex::new(vec![]) });
        let installed = crate::remote::install_test_client(&session.config, &session.credential().unwrap(), Box::new(PersonalTodos(fake.clone())));
        let connection = fingerprint(&session).unwrap();
        let discovered = discover_people_items(&session, &connection, "me", vec![]).unwrap();
        assert!(discovered.complete);
        assert_eq!(discovered.items.len(), 1);
        assert_eq!(discovered.items[0].id.key_tuple(), ("p".into(), "story".into(), "1".into()));
        assert_eq!(discovered.items[0].sources, ["a"]);
        fake.partial_page.store(true, Ordering::SeqCst);
        let partial = discover_people_items(&session, &connection, "me", vec![]).unwrap();
        assert!(!partial.complete);
        assert_eq!(partial.items.len(), 1);
        drop(installed); drop(session); std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn load_reads_personal_sources_and_deduplicates_nodes() {
        let (mut session, dir) = fixture();
        let mut other = session.config.sources[0].clone(); other.id = "b".into();
        session.config.sources.push(other);
        let old = crate::model::domain::WorkItem {
            id: WorkItemId { project_key: Some("p".into()), work_item_type_key: Some("story".into()), work_item_id: "1".into() },
            project_name: None, name: Some("旧缓存事项".into()),
            flow: crate::model::domain::FlowInfo { kind: crate::model::domain::FlowKind::Node, node_name: Some("开发".into()), node_state_key: None, start_state_key_name: None, end_state_key_name: None },
            schedule: crate::model::domain::Schedule { start_raw: Some("2020-01-01".into()), end_raw: Some("2020-01-02".into()) }, raw_json: "{}".into(),
        };
        let run = session.store.begin_run("todo", None, crate::store::RunTrigger::Manual, Some("a"), 1).unwrap();
        session.store.upsert_items(run, &[old], 1).unwrap();
        let fake = Arc::new(Fake { calls: Mutex::new(vec![]), fail_detail: AtomicBool::new(false), partial_page: AtomicBool::new(false), receipts: Mutex::new(vec![]) });
        let installed = crate::remote::install_test_client(&session.config, &session.credential().unwrap(), Box::new(fake.clone()));
        let plan = ScheduleSession::load(&session).unwrap();
        assert_eq!(plan.view.current_user, "me");
        assert!(plan.view.sources.iter().all(|s| s.complete && s.pages == 1));
        assert_eq!(plan.view.targets.len(), 2);
        assert_eq!(plan.view.targets[0].sources, ["a", "b"]);
        assert_eq!(plan.view.targets[0].title, "测试事项");
        assert_eq!(plan.view.targets[0].node_started_at_ms, Some(1794809754000));
        assert_eq!(plan.view.targets[1].node_started_at_ms, None);
        assert_eq!(plan.view.targets[0].baseline, Dates { start: String::new(), end: String::new() });
        assert!(plan.view.targets[0].read_only_reason.is_none());
        assert_eq!(plan.view.targets[0].item_url.as_deref(), Some("https://project.feishu.cn/example/story/detail/1"));
        assert!(plan.view.targets[1].read_only_reason.is_some());
        let calls = fake.calls.lock().unwrap();
        assert_eq!(calls.iter().filter(|(tool, _)| tool == "list_todo").count(), 2);
        assert_eq!(calls.iter().filter(|(tool, _)| tool == "get_node_detail").count(), 1);
        assert_eq!(calls.iter().filter(|(tool, _)| tool == "update_node").count(), 0);
        assert_eq!(plan.view.read_requests, calls.len());
        drop(calls); drop(installed); drop(session); std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn scoped_schedule_skips_details_outside_selected_space() {
        let (session, dir) = fixture();
        let fake = Arc::new(Fake { calls: Mutex::new(vec![]), fail_detail: AtomicBool::new(false), partial_page: AtomicBool::new(false), receipts: Mutex::new(vec![]) });
        let installed = crate::remote::install_test_client(&session.config, &session.credential().unwrap(), Box::new(fake.clone()));
        let plan = ScheduleSession::load_recent_in_space(&session, false, false, None, Some("other")).unwrap();
        assert!(plan.view.sources.iter().all(|source| source.complete));
        assert!(plan.view.targets.is_empty());
        let calls = fake.calls.lock().unwrap();
        assert!(calls.iter().any(|(tool, _)| tool == "list_todo"));
        assert!(!calls.iter().any(|(tool, _)| tool == "get_node_detail" || tool == "get_workitem_brief"));
        drop(calls); drop(installed); drop(session); std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_or_failed_schedule_config_never_opens_editing() {
        for config in [None, Some(json!({"list":[],"pagination":{"has_more":false}}))] {
            let (session, dir) = fixture();
            let fake = Arc::new(Fake { calls: Mutex::new(vec![]), fail_detail: AtomicBool::new(false), partial_page: AtomicBool::new(false), receipts: Mutex::new(vec![]) });
            let installed = crate::remote::install_test_client(&session.config, &session.credential().unwrap(), Box::new(ReadScenario { fake: fake.clone(), pages: vec![], config: config.clone() }));
            let plan = ScheduleSession::load(&session).unwrap();
            assert!(!plan.view.targets.is_empty());
            assert!(plan.view.targets.iter().all(|target| target.read_only_reason.is_some()));
            assert!(plan.view.targets[0].read_only_reason.as_deref().unwrap().contains("配置"));
            if config.is_none() { assert!(!plan.view.sources[0].complete); }
            assert_eq!(fake.calls.lock().unwrap().iter().filter(|(tool, _)| tool == "update_node").count(), 0);
            drop(installed); drop(session); std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn cold_calendar_discovers_scope_without_todo_pages_and_sidebar_ignores_calendar_dates() {
        let (session, dir) = fixture();
        let fake = Arc::new(Fake { calls: Mutex::new(vec![]), fail_detail: AtomicBool::new(false), partial_page: AtomicBool::new(false), receipts: Mutex::new(vec![]) });
        let pages = vec![json!({"list":[{"project_key":"p", "work_item_info":{"work_item_id":"1","work_item_type_key":"story"},
            "schedule":{"start_time":"2020-01-01","end_time":"2020-01-02"}}], "total":1})];
        let config = Some(json!({"list":[{"field_key":"schedule","field_type":"schedule"}],"pagination":{"has_more":false}}));
        let installed = crate::remote::install_test_client(&session.config, &session.credential().unwrap(), Box::new(ReadScenario { fake: fake.clone(), pages, config }));
        let range = Dates { start: "2026-11-16".into(), end: "2026-11-22".into() };
        let calendar = serde_json::to_value(load_calendar(&session, None, None, &range, Vec::new()).unwrap()).unwrap();
        assert_eq!(calendar["complete"], true);
        assert_eq!(calendar["targets"][0]["title"], "日历事项");
        let calls = std::mem::take(&mut *fake.calls.lock().unwrap());
        assert_eq!(calls.iter().map(|(tool, _)| tool.as_str()).collect::<Vec<_>>(),
            ["search_user_info", "search_project_info", "list_workitem_types", "list_schedule"]);
        assert_eq!(calls[3].1["start_time"], range.start);
        assert_eq!(calls[3].1["end_time"], range.end);

        let plan = ScheduleSession::load_internal_traced(&session, true, Some(range), false, false, None, None).unwrap();
        assert!(plan.view.targets.iter().any(|target| target.identity.node == "n1" && target.baseline.start.is_empty() && target.baseline.end.is_empty()));
        let calls = fake.calls.lock().unwrap();
        assert!(calls.iter().any(|(tool, _)| tool == "get_node_detail"));
        assert!(calls.iter().all(|(tool, _)| tool != "list_schedule"));
        drop(calls); drop(installed); drop(session); std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn empty_nodes_conflicting_with_todo_are_incomplete_and_read_only() {
        for without_node_info in [false, true] {
            let (session, dir) = fixture();
            let fake = Arc::new(Fake { calls: Mutex::new(vec![]), fail_detail: AtomicBool::new(false), partial_page: AtomicBool::new(false), receipts: Mutex::new(vec![]) });
            let installed = crate::remote::install_test_client(&session.config, &session.credential().unwrap(), Box::new(EmptyNodes(fake, without_node_info)));
            let plan = ScheduleSession::load(&session).unwrap();
            assert!(!plan.view.sources[0].complete);
            assert_eq!(plan.view.failed_items, 1);
            assert!(!plan.view.targets.is_empty());
            assert!(plan.view.targets.iter().all(|target| target.source_aggregate && target.read_only_reason.is_some()));
            drop(installed); drop(session); std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn confirmed_empty_first_todo_page_completes_schedule_read() {
        let (session, dir) = fixture();
        let fake = Arc::new(Fake { calls: Mutex::new(vec![]), fail_detail: AtomicBool::new(false), partial_page: AtomicBool::new(false), receipts: Mutex::new(vec![]) });
        let installed = crate::remote::install_test_client(&session.config, &session.credential().unwrap(),
            Box::new(ReadScenario { fake: fake.clone(), pages: vec![json!({"list":null,"total":0})], config: None }));
        let plan = ScheduleSession::load(&session).unwrap();
        assert!(plan.view.sources[0].complete);
        assert!(plan.view.sources[0].error.is_none());
        assert_eq!(plan.view.sources[0].pages, 1);
        assert!(plan.view.targets.is_empty());
        assert_eq!(fake.calls.lock().unwrap().iter().filter(|(tool, _)| tool == "list_todo").count(), 1);
        drop(installed); drop(session); std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn inconsistent_totals_and_missing_item_identity_are_not_complete() {
        let row = json!({"project_key":"p","work_item_info":{"work_item_id":"1","work_item_type_key":"story","work_item_name":"任务"}});
        let other = json!({"project_key":"p","work_item_info":{"work_item_id":"2","work_item_type_key":"story"}});
        let missing = json!({"work_item_info":{"work_item_id":"1","work_item_type_key":"story"}});
        let scenarios = vec![
            vec![json!({"list":[row.clone()],"total":"invalid"})],
            vec![json!({"list":[row.clone(), other.clone()],"total":1})],
            vec![json!({"list":[row.clone()],"total":3}), json!({"list":[other.clone()],"total":2})],
            vec![json!({"list":[row.clone()],"total":2}), json!({"list":null,"total":0})],
            vec![json!({"list":[row.clone()],"total":3}), json!({"list":[row, other],"total":3})],
            vec![json!({"list":[missing],"total":1})],
        ];
        for pages in scenarios {
            let (session, dir) = fixture();
            let fake = Arc::new(Fake { calls: Mutex::new(vec![]), fail_detail: AtomicBool::new(false), partial_page: AtomicBool::new(false), receipts: Mutex::new(vec![]) });
            let installed = crate::remote::install_test_client(&session.config, &session.credential().unwrap(), Box::new(ReadScenario { fake, pages, config: Some(json!({"list":[{"field_key":"schedule"}],"pagination":{"has_more":false}})) }));
            let plan = ScheduleSession::load(&session).unwrap();
            assert!(!plan.view.sources[0].complete);
            assert!(plan.view.sources[0].error.is_some());
            assert!(plan.view.targets.iter().all(|target| !target.identity.project.is_empty()));
            drop(installed); drop(session); std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn partial_page_is_not_reported_complete() {
        let (session, dir) = fixture();
        let fake = Arc::new(Fake { calls: Mutex::new(vec![]), fail_detail: AtomicBool::new(false), partial_page: AtomicBool::new(true), receipts: Mutex::new(vec![]) });
        let installed = crate::remote::install_test_client(&session.config, &session.credential().unwrap(), Box::new(fake));
        let plan = ScheduleSession::load(&session).unwrap();
        assert!(!plan.view.sources[0].complete);
        assert!(plan.view.sources[0].error.is_some());
        assert_eq!(plan.view.sources[0].pages, 1);
        assert!(!plan.view.targets.is_empty());
        drop(installed); drop(session); std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn page_limit_marks_source_incomplete() {
        let (mut session, dir) = fixture();
        session.config.max_pages = 1;
        let fake = Arc::new(Fake { calls: Mutex::new(vec![]), fail_detail: AtomicBool::new(false), partial_page: AtomicBool::new(true), receipts: Mutex::new(vec![]) });
        let installed = crate::remote::install_test_client(&session.config, &session.credential().unwrap(), Box::new(fake));
        let plan = ScheduleSession::load(&session).unwrap();
        assert!(!plan.view.sources[0].complete);
        assert!(plan.view.sources[0].error.as_deref().unwrap().contains("上限"));
        drop(installed); drop(session); std::fs::remove_dir_all(dir).unwrap();
    }

    fn change(id: &str) -> Change {
        Change {
            id: id.into(),
            start: "2026-11-13".into(),
            end: "2026-11-16".into(),
            cancel: false,
        }
    }

    #[test]
    fn mixed_shared_node_targets_are_readable_but_never_written() {
        let (session, dir) = fixture();
        let fake = Arc::new(Fake { calls: Mutex::new(vec![]), fail_detail: AtomicBool::new(false), partial_page: AtomicBool::new(false), receipts: Mutex::new(vec![]) });
        let installed = crate::remote::install_test_client(&session.config, &session.credential().unwrap(), Box::new(fake.clone()));
        let mut plan = ScheduleSession::load(&session).unwrap();
        let sid = plan.view.session_id.clone();
        let id = WorkItemId { project_key: Some("p".into()), work_item_type_key: Some("story".into()), work_item_id: "1".into() };
        for (owners, unknown) in [
            (json!([{"user_key":"me"},{"user_key":"other"}]), false),
            (json!([{"user_key":"me"},{"name":"身份不明"}]), true),
        ] {
            let node = json!({"basic":{"node_key":"n","status":"doing"},"assignees":{"owners":owners},"schedule":{"estimate_start_time":1794499200000i64,"estimate_finish_time":1794499200000i64}});
            let mut targets = Vec::new();
            build_targets(&mut targets, &sid, "c", "me", &id, "共同任务", &BTreeSet::new(), &node);
            assert_eq!(targets.len(), 1);
            let target = &targets[0];
            assert_eq!(target.identity.scope, "node");
            assert!(!target.baseline.start.is_empty() && !target.baseline.end.is_empty());
            assert_eq!(target.unknown_owner, unknown);
            assert_eq!(target.read_only_reason.as_deref(), Some("仅可编辑明确属于自己的排期"));
            let target_id = target.id.clone();
            plan.view.targets = targets;
            let error = plan.sync(&session, &sid, vec![change(&target_id)]).unwrap_err();
            assert!(error.to_string().contains("仅可编辑明确属于自己的排期"));
            assert_eq!(fake.calls.lock().unwrap().iter().filter(|(tool, _)| tool == "update_node").count(), 0);
        }
        drop(installed); drop(session); std::fs::remove_dir_all(dir).unwrap();
    }

    fn named_targets(project: &str) -> Vec<Target> {
        let id = WorkItemId {
            project_key: Some(project.into()),
            work_item_type_key: Some("story".into()),
            work_item_id: "1".into(),
        };
        let node = json!({"basic":{"node_key":"n","status":"doing"},
            "assignees":{"owners":[{"user_key":"user-123456"}]},
            "assignee_schedule_list":[{"assignee":{"user_key":"user-123456"},
                "schedule_info":{"estimate_start_time":null,"estimate_finish_time":null}}]});
        let mut targets = Vec::new();
        build_targets(&mut targets, "s", "c", "me", &id, "title", &BTreeSet::new(), &node);
        targets
    }

    #[test]
    fn recent_window_preserves_outside_nodes_only_for_people_context() {
        let base = named_targets("p").remove(0);
        let targets = [
            Dates { start: "2026-11-23".into(), end: "2026-11-24".into() },
            Dates { start: "2026-10-01".into(), end: "2026-10-02".into() },
            Dates { start: "2026-12-10".into(), end: "2026-12-11".into() },
            Dates { start: String::new(), end: String::new() },
        ].into_iter().map(|baseline| Target { baseline, ..base.clone() }).collect();
        let mut view = LoadResult {
            session_id: "s".into(), connection: "c".into(),
            recent_range: Some(Dates { start: "2026-11-23".into(), end: "2026-12-06".into() }),
            history_scopes: Vec::new(), defect_projects: Vec::new(), space_names: BTreeMap::new(), current_user: "me".into(),
            current_user_name: String::new(), current_user_avatar: None, people_loaded: false, people: Vec::new(),
            account_error: None, read_at_ms: 0, sources: Vec::new(), targets,
            failed_items: 0, item_errors: Vec::new(), read_requests: 0,
        };
        retain_recent_targets(&mut view);
        retain_recent_targets(&mut view);
        assert_eq!(view.targets.len(), 4);
        assert_eq!(view.targets.iter().map(|target| target.people_only).collect::<Vec<_>>(), [false, true, true, false]);
        assert_eq!(view.history_scopes.len(), 1);
        assert_eq!(view.history_scopes[0].users, ["user-123456"]);
    }

    #[test]
    fn person_names_prefer_current_data_then_same_project_cache_then_short_id() {
        let (session, dir) = fixture();
        let context = crate::creation::account_context_for_key(&session, "me").unwrap();
        session.store.save_creation_people(&context, "real", &BTreeMap::from([
            ("user-123456".into(), "缓存姓名".into()),
        ])).unwrap();
        let mut cached = named_targets("real");
        let mut current = named_targets("real");
        current[0].owner_name = "本轮姓名".into();
        current[0].owners[0].name = "本轮姓名".into();
        let mut other = named_targets("alias");
        finish_person_names(&session, "me", &mut cached);
        finish_person_names(&session, "me", &mut current);
        finish_person_names(&session, "me", &mut other);
        for (targets, expected) in [(&cached, "缓存姓名"), (&current, "本轮姓名"), (&other, "123456")] {
            assert_eq!(targets[0].owner_name, expected);
            assert_eq!(targets[0].owners[0].name, expected);
        }
        drop(session);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn person_cache_is_isolated_by_account_connection_and_database() {
        let (mut session, dir) = fixture();
        let context = crate::creation::account_context_for_key(&session, "me").unwrap();
        session.store.save_creation_people(&context, "real", &BTreeMap::from([
            ("user-123456".into(), "私有姓名".into()),
        ])).unwrap();
        for current in ["", "   ", "other"] {
            let mut targets = named_targets("real");
            finish_person_names(&session, current, &mut targets);
            assert_eq!(targets[0].owner_name, "123456");
            assert_eq!(targets[0].owners[0].name, "123456");
        }
        let endpoint = session.config.endpoint.clone();
        session.config.endpoint = "https://other.example".into();
        let mut targets = named_targets("real");
        finish_person_names(&session, "me", &mut targets);
        assert_eq!(targets[0].owners[0].name, "123456");
        session.config.endpoint = endpoint;
        session.config.db_path = dir.join("other.db");
        let mut targets = named_targets("real");
        finish_person_names(&session, "me", &mut targets);
        assert_eq!(targets[0].owners[0].name, "123456");
        drop(session);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn observed_names_propagate_only_within_same_project_and_shared_owner_is_resolved() {
        let (session, dir) = fixture();
        let context = crate::creation::account_context_for_key(&session, "me").unwrap();
        session.store.save_creation_people(&context, "real", &BTreeMap::from([
            ("user-123456".into(), "旧缓存".into()),
        ])).unwrap();
        let mut targets = named_targets("real");
        targets[0].owner_name = "本轮姓名".into();
        targets[0].owners[0].name = "本轮姓名".into();
        targets.extend(named_targets("real"));
        targets.extend(named_targets("other"));
        let mut shared = named_targets("real").remove(0);
        shared.identity.owner = None;
        targets.push(shared);
        finish_person_names(&session, "me", &mut targets);
        assert_eq!(targets[1].owner_name, "本轮姓名");
        assert_eq!(targets[1].owners[0].name, "本轮姓名");
        assert_eq!(targets[2].owners[0].name, "123456");
        assert_eq!(targets[3].owner_name, "本轮姓名");
        assert_eq!(targets[3].owners[0].name, "本轮姓名");
        drop(session);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn shared_owner_ignores_unidentified_people_and_prefers_real_name_cn() {
        let (session, dir) = fixture();
        let id = WorkItemId { project_key: Some("real".into()), work_item_type_key: Some("story".into()), work_item_id: "1".into() };
        let node = json!({"basic":{"node_key":"n","status":"doing"},
            "assignees":{"owners":[{"name":"身份不明"}, {"user_key":"user-123456","name":"user-123456","name_cn":"本轮姓名"}]},
            "schedule":{"estimate_start_time":null,"estimate_finish_time":null}});
        let mut targets = Vec::new();
        build_targets(&mut targets, "s", "c", "me", &id, "title", &BTreeSet::new(), &node);
        finish_person_names(&session, "me", &mut targets);
        assert_eq!(targets[0].owner_name, "本轮姓名");
        assert_eq!(targets[0].owners.len(), 1);
        assert_eq!(targets[0].owners[0].name, "本轮姓名");
        assert_eq!(user_name(&json!({"user_key":"u","name":"u","name_cn":"真实姓名"})), "真实姓名");
        drop(session);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn canonical_target_uses_same_identity_for_lock_write_and_ledger() {
        let (session, dir) = fixture();
        let fake = Arc::new(Fake { calls: Mutex::new(vec![]), fail_detail: AtomicBool::new(false), partial_page: AtomicBool::new(false), receipts: Mutex::new(vec![ToolResultPayload::from_text("success")]) });
        let installed = crate::remote::install_test_client(&session.config, &session.credential().unwrap(), Box::new(fake.clone()));
        let mut plan = writable_plan(&session);
        let target = &mut plan.view.targets[0];
        target.identity.project = "real".into();
        target.sources = vec!["a".into(), "b".into()];
        let target_id = target.id.clone();
        let sid = plan.view.session_id.clone();
        let canonical = WorkItemId { project_key: Some("real".into()), work_item_type_key: Some("story".into()), work_item_id: "1".into() };
        let guard = crate::remote::runtime().unwrap().block_on(crate::item_access::lock_workflow(&session.store, &canonical));
        let blocked = plan.sync_with_lock_timeout(&session, &sid, vec![change(&target_id)], std::time::Duration::from_millis(50)).unwrap();
        assert_eq!(blocked.targets[0].result, "unsent");
        assert_eq!(blocked.write_requests, 0);
        drop(guard);
        assert_eq!(plan.sync(&session, &sid, vec![change(&target_id)]).unwrap().targets[0].result, "accepted");
        assert_eq!(fake.calls.lock().unwrap().iter().find(|(t, _)| t == "update_node").unwrap().1["project_key"], "real");
        assert_eq!(session.store.recent_actions("real|story|1", 10).unwrap().len(), 1);
        assert!(session.store.recent_actions("alias|story|1", 10).unwrap().is_empty());
        drop(installed); drop(session); std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn receipt_requires_the_whole_unstructured_response_to_be_valid() {
        let payload = |blocks: &[&str]| ToolResultPayload {
            text_blocks: blocks.iter().map(|s| (*s).to_owned()).collect(),
            ..Default::default()
        };
        for blocks in [vec!["success"], vec!["success", "log_id: sample"], vec!["success\nlog_id: sample"], vec!["{\"code\":0}", "log_id: sample"], vec!["{\"code\":0}\nlog_id: sample"]] {
            assert!(schedule_receipt_accepted(&payload(&blocks)), "{blocks:?}");
        }
        for blocks in [vec!["{\"code\":0}", "error: rejected"], vec!["{\"code\":0}\nerror: rejected"], vec!["error: rejected", "{\"code\":0}"], vec!["success", "error: rejected"], vec![""], vec!["unknown"]] {
            assert!(!schedule_receipt_accepted(&payload(&blocks)), "{blocks:?}");
        }
        assert!(!schedule_receipt_accepted(&ToolResultPayload::err("success")));
        assert!(schedule_receipt_accepted(&ToolResultPayload { structured: Some(json!({"code":0})), text_blocks: vec!["error: rejected".into()], is_error: false }));
        assert!(!schedule_receipt_accepted(&ToolResultPayload { structured: Some(json!({"success":false})), text_blocks: vec!["success".into()], is_error: false }));
        assert!(!schedule_receipt_accepted(&ToolResultPayload { structured: Some(json!({"code":0})), text_blocks: vec!["success".into()], is_error: true }));
    }

    #[test]
    fn single_target_receipt_without_readback() {
        let (session, dir) = fixture();
        let fake = Arc::new(Fake {
            calls: Mutex::new(vec![]),
            fail_detail: AtomicBool::new(false),
            partial_page: AtomicBool::new(false),
            receipts: Mutex::new(vec![ToolResultPayload::from_text("success\nlog_id: test")]),
        });
        let installed = crate::remote::install_test_client(
            &session.config,
            &session.credential().unwrap(),
            Box::new(fake.clone()),
        );
        let mut plan = writable_plan(&session);
        assert_eq!(plan.view.targets.len(), 1);
        let target = plan.view.targets[0].clone();
        assert_eq!(target.baseline.start, "", "个人空值不能继承节点总日期");
        assert!(target.read_only_reason.is_none());
        let before = fake.calls.lock().unwrap().len();
        assert_eq!(plan.view.read_requests, before);
        let sid = plan.view.session_id.clone();
        let result = plan.sync(&session, &sid, vec![change(&target.id)]).unwrap();
        assert_eq!(result.targets[0].result, "accepted");
        assert_eq!(result.write_requests, 1);
        let actions = session.store.recent_actions("p|story|1", 10).unwrap();
        assert_eq!(actions[0].status, "unknown");
        assert!(!actions[0].verified);
        assert_eq!(
            actions[0].detail.as_deref(),
            Some("收到成功回执，未回读核验")
        );
        let calls = fake.calls.lock().unwrap();
        assert_eq!(calls.len(), before + 1);
        let args = &calls.last().unwrap().1;
        assert_eq!(args["schedules"][0]["owners"], json!(["me"]));
        assert_eq!(
            args["schedules"][0]["estimate_start_date"],
            json!(date_ms("2026-11-13").unwrap())
        );
        assert_eq!(args["schedules"][0]["clear_schedule"], false);
        assert!(args.get("node_schedule").is_none() && args.get("fields").is_none());
        drop(calls);
        let next = ScheduleSession::load(&session).unwrap();
        assert!(!next.view.targets.is_empty());
        assert!(next.view.read_requests > 0);
        drop(installed);
        drop(session);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn invalid_batch_sends_nothing_and_unknown_receipt_freezes_target() {
        let (session, dir) = fixture();
        let fake = Arc::new(Fake {
            calls: Mutex::new(vec![]),
            fail_detail: AtomicBool::new(false),
            partial_page: AtomicBool::new(false),
            receipts: Mutex::new(vec![ToolResultPayload {
                text_blocks: vec!["{\"code\":0}".into(), "error: rejected".into()],
                ..Default::default()
            }]),
        });
        let installed = crate::remote::install_test_client(
            &session.config,
            &session.credential().unwrap(),
            Box::new(fake.clone()),
        );
        let mut plan = writable_plan(&session);
        let sid = plan.view.session_id.clone();
        let id = plan.view.targets[0].id.clone();
        let before = fake.calls.lock().unwrap().len();
        let mut invalid = change(&id);
        invalid.cancel = true;
        assert!(plan.sync(&session, &sid, vec![invalid]).is_err());
        assert_eq!(fake.calls.lock().unwrap().len(), before);
        assert_eq!(
            plan.sync(&session, &sid, vec![change(&id)])
                .unwrap()
                .targets[0]
                .result,
            "uncertain"
        );
        assert!(plan.view.targets[0].baseline.start.is_empty());
        assert!(plan.sync(&session, &sid, vec![change(&id)]).is_err());
        assert_eq!(fake.calls.lock().unwrap().len(), before + 1);
        drop(installed);
        drop(session);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn receipts_are_conservative_and_uncertain_node_does_not_stop_other_nodes() {
        let (session, dir) = fixture();
        let fake = Arc::new(Fake {
            calls: Mutex::new(vec![]),
            fail_detail: AtomicBool::new(false),
            partial_page: AtomicBool::new(false),
            receipts: Mutex::new(vec![
                ToolResultPayload {
                    structured: Some(json!({"success":false})),
                    text_blocks: vec!["success".into()],
                    is_error: false,
                },
                ToolResultPayload {
                    text_blocks: vec!["success".into(), "log_id: sample".into()],
                    ..Default::default()
                },
            ]),
        });
        let installed = crate::remote::install_test_client(
            &session.config,
            &session.credential().unwrap(),
            Box::new(fake.clone()),
        );
        let mut plan = writable_plan(&session);
        let first = plan.view.targets[0].clone();
        let mut same_node = first.clone();
        same_node.id = "same-node".into();
        let mut other = first.clone();
        other.id = "other-node".into();
        other.identity.node = "other".into();
        other.node_id = "other".into();
        plan.view.targets.extend([same_node, other]);
        let sid = plan.view.session_id.clone();
        let before = fake.calls.lock().unwrap().len();
        let result = plan
            .sync(
                &session,
                &sid,
                vec![change(&first.id), change("same-node"), change("other-node")],
            )
            .unwrap();
        assert_eq!(
            result.targets.iter().map(|r| r.result).collect::<Vec<_>>(),
            vec!["uncertain", "unsent", "accepted"]
        );
        assert_eq!(result.write_requests, 2);
        assert!(plan
            .sync(&session, &sid, vec![change("same-node")])
            .is_err());
        assert_eq!(fake.calls.lock().unwrap().len(), before + 2);
        drop(installed);
        drop(session);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn personal_schedule_reuses_only_matching_owner_names() {
        let id = WorkItemId {
            project_key: Some("p".into()),
            work_item_type_key: Some("t".into()),
            work_item_id: "1".into(),
        };
        let node = json!({
            "basic":{"node_key":"n","status":"doing"},
            "assignees":{"owners":[
                {"user_key":"other","name":"其他人"},
                {"user_key":"me","name_cn":"本人"},
                {"user_key":"placeholder","name":"节点真实姓名"}
            ]},
            "assignee_schedule_list":[
                {"assignee":{"user_key":"me"},"schedule_info":{"estimate_start_time":null,"estimate_finish_time":null}},
                {"assignee":{"user_key":"missing"},"schedule_info":{"estimate_start_time":null,"estimate_finish_time":null}},
                {"assignee":{"user_key":"other","name":"排期姓名"},"schedule_info":{"estimate_start_time":null,"estimate_finish_time":null}},
                {"assignee":{"user_key":"placeholder","name":"placeholder"},"schedule_info":{"estimate_start_time":null,"estimate_finish_time":null}}
            ]
        });
        let mut targets = Vec::new();
        build_targets(&mut targets, "s", "c", "me", &id, "title", &BTreeSet::new(), &node);
        for (target, (key, name)) in targets.iter().zip([
            ("me", "本人"), ("other", "排期姓名"), ("placeholder", "节点真实姓名")
        ]) {
            assert_eq!(target.identity.owner.as_deref(), Some(key));
            assert_eq!(target.owner_name, name);
            assert_eq!(target.owners[0].id, key);
            assert_eq!(target.owners[0].name, name);
        }
        assert_eq!(targets.len(), 3);
    }

    #[test]
    fn finished_node_does_not_attribute_stale_personal_dates_to_removed_owner() {
        let id = WorkItemId {
            project_key: Some("p".into()),
            work_item_type_key: Some("t".into()),
            work_item_id: "1".into(),
        };
        let mut node = json!({
            "basic": {"node_key": "backend", "name": "后端代码研发", "status": "finished"},
            "assignees": {"owners": [{"user_key": "backend-owner"}]},
            "assignee_schedule_list": [
                {"assignee": {"user_key": "former-owner"}, "schedule_info": {"estimate_start_time": 1794499200000i64, "estimate_finish_time": 1794499200000i64}},
                {"assignee": {"user_key": "backend-owner"}, "schedule_info": {"estimate_start_time": 1794585600000i64, "estimate_finish_time": 1794585600000i64}}
            ]
        });
        let mut targets = Vec::new();
        build_targets(&mut targets, "s", "c", "former-owner", &id, "事项", &BTreeSet::new(), &node);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].identity.owner.as_deref(), Some("backend-owner"));
        assert_eq!(targets[0].baseline.start, date(&json!(1794585600000i64)).unwrap());
        assert!(targets[0].read_only_reason.is_some());

        node["assignees"]["owners"].as_array_mut().unwrap().push(json!({"name": "身份不明"}));
        targets.clear();
        build_targets(&mut targets, "s", "c", "former-owner", &id, "事项", &BTreeSet::new(), &node);
        assert_eq!(targets.len(), 2);
        assert!(targets[0].identity.owner.is_none() && targets[0].unknown_owner);
        assert_eq!(targets[1].identity.owner.as_deref(), Some("backend-owner"));

        // Some completed nodes only return personal schedules.
        node.as_object_mut().unwrap().remove("assignees");
        targets.clear();
        build_targets(&mut targets, "s", "c", "former-owner", &id, "事项", &BTreeSet::new(), &node);
        assert_eq!(targets.len(), 2);
        assert!(targets.iter().all(|target| target.identity.owner.is_none()
            && target.owners.is_empty()
            && target.unknown_owner
            && target.read_only_reason.is_some()));
    }

    #[test]
    fn duplicate_identical_owner_schedules_merge_but_conflicts_stay_read_only() {
        let id = WorkItemId { project_key: Some("p".into()), work_item_type_key: Some("t".into()), work_item_id: "1".into() };
        let schedule = json!({"assignee":{"user_key":"me"},"schedule_info":{"estimate_start_time":null,"estimate_finish_time":null}});
        let mut node = json!({"basic":{"node_key":"n","status":"doing"},"assignees":{"owners":[{"user_key":"me"}]},"assignee_schedule_list":[schedule.clone(),schedule.clone()]});
        let mut targets = Vec::new();
        build_targets(&mut targets, "s", "c", "me", &id, "title", &BTreeSet::new(), &node);
        assert_eq!(targets.len(), 1);
        assert!(targets[0].read_only_reason.is_none());
        node["assignee_schedule_list"][1]["schedule_info"]["estimate_start_time"] = json!(1794499200000i64);
        targets.clear();
        build_targets(&mut targets, "s", "c", "me", &id, "title", &BTreeSet::new(), &node);
        assert_eq!(targets.len(), 1);
        assert!(targets.iter().all(|target| target.read_only_reason.is_some()));
        assert!(targets.iter().all(incomplete_target));
    }

    #[test]
    fn incomplete_node_data_is_detected_even_when_status_or_account_is_read_only() {
        let missing_owner = json!({"basic":{"node_key":"n","status":"not_started"},"assignees":{"owners":[{"user_key":"me"}]},
            "assignee_schedule_list":[{"assignee":{},"schedule_info":{"estimate_start_time":null,"estimate_finish_time":null}}]});
        assert!(node_data_incomplete(&missing_owner));
        let missing_owners = json!({"basic":{"node_key":"n","status":"doing"},"schedule":{"estimate_start_time":null,"estimate_finish_time":null}});
        assert!(node_data_incomplete(&missing_owners));
        let empty_owners = json!({"basic":{"node_key":"n","status":"doing"},"assignees":{"owners":[]},"schedule":{"estimate_start_time":null,"estimate_finish_time":null}});
        assert!(!node_data_incomplete(&empty_owners));
    }

    #[test]
    fn finished_ownerless_schedule_uses_node_dates_without_an_item_failure() {
        let id = WorkItemId { project_key: Some("p".into()), work_item_type_key: Some("story".into()), work_item_id: "1".into() };
        let node = json!({
            "basic":{"node_key":"n","status":"finished"},
            "assignees":{"owners":[]},
            "schedule":{"estimate_start_time":"2026-11-13","estimate_finish_time":"2026-11-14"},
            "assignee_schedule_list":[{"assignee":null,"schedule_info":{"estimate_start_time":"2026-11-13","estimate_finish_time":"2026-11-14"}}]
        });
        assert!(!node_data_incomplete(&node));
        let mut targets = Vec::new();
        build_targets(&mut targets, "s", "c", "me", &id, "测试需求", &BTreeSet::new(), &node);
        assert_eq!(targets.len(), 1);
        let target = &targets[0];
        assert!(!incomplete_target(target));
        assert_eq!(target.identity.scope, "node");
        assert!(target.identity.owner.is_none() && target.owners.is_empty());
        assert_eq!(target.baseline.start, "2026-11-13");
        assert_eq!(target.baseline.end, "2026-11-14");
        assert!(target.read_only_reason.is_some());

        let mut active = node.clone();
        active["basic"]["status"] = json!("doing");
        let mut missing_dates = node.clone();
        missing_dates["schedule"] = Value::Null;
        let mut different_dates = node.clone();
        different_dates["assignee_schedule_list"][0]["schedule_info"]["estimate_start_time"] = json!("2026-11-12");
        let mut assigned = node;
        assigned["assignees"]["owners"] = json!([{"user_key":"me"}]);
        for incomplete in [active, missing_dates, different_dates, assigned] {
            assert!(node_data_incomplete(&incomplete));
            let mut targets = Vec::new();
            build_targets(&mut targets, "s", "c", "me", &id, "测试需求", &BTreeSet::new(), &incomplete);
            assert!(targets.iter().all(|target| target.read_only_reason.is_some()));
        }
    }

    #[test]
    fn conflicting_node_or_owner_identity_cannot_be_edited() {
        let id = WorkItemId { project_key: Some("p".into()), work_item_type_key: Some("t".into()), work_item_id: "1".into() };
        let base = json!({"basic":{"node_key":"n","status":"doing"},"assignees":{"owners":[{"user_key":"me"}]},
            "assignee_schedule_list":[{"assignee":{"user_key":"me"},"schedule_info":{"estimate_start_time":null,"estimate_finish_time":null}}]});
        let mut conflicting_key = base.clone(); conflicting_key["node_key"] = json!("another-node");
        let mut missing_owners = base.clone(); missing_owners["assignees"] = json!({});
        let mut different_owner = base.clone(); different_owner["assignees"]["owners"] = json!([{"user_key":"other"}]);
        let mut unknown_row = base; unknown_row["assignee_schedule_list"].as_array_mut().unwrap().push(json!({"assignee":{},"schedule_info":{"estimate_start_time":null,"estimate_finish_time":null}}));
        for node in [conflicting_key, missing_owners, different_owner, unknown_row] {
            assert!(node_data_incomplete(&node));
            let mut targets = Vec::new();
            build_targets(&mut targets, "s", "c", "me", &id, "任务", &BTreeSet::new(), &node);
            assert!(!targets.is_empty());
            assert!(targets.iter().all(|target| target.read_only_reason.is_some()));
        }
    }

    #[test]
    fn identical_source_aggregates_merge_sources_without_inventing_ownership() {
        let id = WorkItemId { project_key: Some("p".into()), work_item_type_key: Some("t".into()), work_item_id: "1".into() };
        let row = json!({"node_info":{"node_name":"开发"},"schedule":{"start_time":"1794499200000","end_time":"1794499200000"}});
        let mut targets = Vec::new();
        build_aggregate_targets(&mut targets, "s", &id, &[("a".into(), row.clone()), ("b".into(), row)], "只读");
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].sources, ["a", "b"]);
        assert!(targets[0].source_aggregate && targets[0].read_only_reason.is_some());
    }

    #[test]
    fn personal_and_shared_scope_preserve_identity_and_guard_malformed_data() {
        let id = WorkItemId {
            project_key: Some("p".into()),
            work_item_type_key: Some("t".into()),
            work_item_id: "1".into(),
        };
        let mut out = Vec::new();
        let node = json!({"basic":{"node_key":"n","status":"doing"},"assignees":{"owners":[{"user_key":"me"},{"user_key":"other"}]},"schedule":{}});
        build_targets(
            &mut out,
            "s",
            "c",
            "me",
            &id,
            "title",
            &BTreeSet::new(),
            &node,
        );
        assert_eq!(out[0].identity.scope, "node");
        assert_eq!(out[0].owners.len(), 2);
        assert!(out[0].read_only_reason.is_some());
        let mut malformed = node;
        malformed["assignees"]["owners"] = json!([{"user_key":"me"}]);
        malformed["assignee_schedule_list"] = json!("unexpected");
        out.clear();
        build_targets(
            &mut out,
            "s",
            "c",
            "me",
            &id,
            "title",
            &BTreeSet::new(),
            &malformed,
        );
        assert!(out[0].read_only_reason.is_some());
        out.clear();
        let unknown = json!({"basic":{"node_key":"n","status":"doing"},"assignees":{"owners":[{"user_key":"me"}]},"schedule":{}});
        build_targets(
            &mut out,
            "s",
            "c",
            "",
            &id,
            "title",
            &BTreeSet::new(),
            &unknown,
        );
        assert_eq!(
            out[0].read_only_reason.as_deref(),
            Some("未能确认当前飞书账号")
        );
        assert_eq!(date_ms("2026-02-30"), None);
        assert_eq!(date_ms("2026-1-01"), None);
    }

    #[test]
    fn node_failure_preserves_only_read_only_aggregate() {
        let (session, dir) = fixture();
        let fake = Arc::new(Fake { calls: Mutex::new(vec![]), fail_detail: AtomicBool::new(true), partial_page: AtomicBool::new(false), receipts: Mutex::new(vec![]) });
        let installed = crate::remote::install_test_client(&session.config, &session.credential().unwrap(), Box::new(fake));
        let plan = ScheduleSession::load(&session).unwrap();
        assert_eq!(plan.view.failed_items, 1);
        assert!(!plan.view.sources[0].complete);
        assert!(plan.view.targets.iter().all(|t| t.source_aggregate && t.read_only_reason.is_some()));
        assert_eq!(plan.view.item_errors[0].sources, ["a"]);
        drop(installed); drop(session); std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_dates_and_node_identity_never_create_writable_baselines() {
        let id = WorkItemId {
            project_key: Some("p".into()),
            work_item_type_key: Some("t".into()),
            work_item_id: "1".into(),
        };
        let mut out = Vec::new();
        let node = json!({"basic":{"status":"doing"},"assignees":{"owners":[{"user_key":"me"}]},
            "schedule":{"estimate_start_time":1750000000000i64,"estimate_finish_time":null}});
        build_targets(
            &mut out,
            "s",
            "c",
            "me",
            &id,
            "title",
            &BTreeSet::new(),
            &node,
        );
        assert!(!out[0].baseline.start.is_empty());
        assert!(out[0]
            .read_only_reason
            .as_ref()
            .unwrap()
            .contains("节点身份"));
        let mut node = node;
        node["basic"]["node_key"] = json!("n");
        node["schedule"]
            .as_object_mut()
            .unwrap()
            .remove("estimate_finish_time");
        out.clear();
        build_targets(
            &mut out,
            "s",
            "c",
            "me",
            &id,
            "title",
            &BTreeSet::new(),
            &node,
        );
        assert!(!out[0].baseline.start.is_empty());
        assert_eq!(out[0].baseline.end, "");
        assert!(out[0].read_only_reason.is_none());
        assert_eq!(
            dates(&json!({})),
            Some(Dates {
                start: String::new(),
                end: String::new()
            })
        );
        assert_eq!(
            dates(&Value::Null),
            Some(Dates {
                start: String::new(),
                end: String::new()
            })
        );
        assert!(dates(&json!({"estimate_start_time":null,"estimate_finish_time":null})).is_some());
        assert!(dates(&json!("invalid")).is_none());
        assert!(dates(&json!({"estimate_start_time":"invalid"})).is_none());
        node["schedule"] = json!({"estimate_start_time":"invalid"});
        out.clear();
        build_targets(
            &mut out,
            "s",
            "c",
            "me",
            &id,
            "title",
            &BTreeSet::new(),
            &node,
        );
        assert!(out[0].read_only_reason.is_some());
    }

    struct NodePages(Vec<Value>);
    #[async_trait]
    impl TodoSource for NodePages {
        async fn describe(&self) -> Result<ConnectionInfo, BackendError> {
            unreachable!()
        }
        async fn close(&mut self) {}
        async fn call_tool(
            &self,
            _: &str,
            args: &Map<String, Value>,
        ) -> Result<ToolResultPayload, BackendError> {
            Ok(ToolResultPayload::from_json(
                self.0[(args["page_num"].as_u64().unwrap() - 1) as usize].clone(),
            ))
        }
    }

    #[test]
    fn node_pagination_accepts_observed_detail_without_pagination_but_rejects_unsafe_pages() {
        let id = WorkItemId {
            project_key: Some("p".into()),
            work_item_type_key: Some("t".into()),
            work_item_id: "1".into(),
        };
        let one = json!({"basic":{"node_key":"n"}});
        let rt = crate::remote::runtime().unwrap();
        assert_eq!(
            rt.block_on(fetch_nodes(
                &NodePages(vec![json!({"detail":[one.clone()]})]),
                &id,
                3
            ))
            .unwrap()
            .len(),
            1
        );
        assert_eq!(rt.block_on(fetch_nodes(
            &NodePages(vec![json!({"list":[one.clone(),one.clone()],"pagination":{"has_more":false}})]), &id, 3
        )).unwrap().len(), 1);
        assert_eq!(rt.block_on(fetch_nodes(
            &NodePages(vec![json!({"list":[{"basic":{"name":"身份不明"}},{"basic":{"name":"身份不明"}}],"pagination":{"has_more":false}})]), &id, 3
        )).unwrap().len(), 1);
        assert!(rt.block_on(fetch_nodes(
            &NodePages(vec![json!({"list":[one.clone(),{"basic":{"node_key":"n","name":"冲突"}}],"pagination":{"has_more":false}})]), &id, 3
        )).is_err());
        assert!(rt
            .block_on(fetch_nodes(
                &NodePages(vec![json!({"list":[one.clone()],"pagination":{}})]),
                &id,
                3
            ))
            .is_err());
        assert!(rt
            .block_on(fetch_nodes(
                &NodePages(vec![
                    json!({"list":[one.clone()],"pagination":{"has_more":true}}),
                    json!({"list":[one.clone()],"pagination":{"has_more":false}})
                ]),
                &id,
                3
            ))
            .is_err());
        assert!(rt
            .block_on(fetch_nodes(
                &NodePages(vec![
                    json!({"list":[{"basic":{"node_key":"n1"}}],"pagination":{"has_more":true}}),
                    json!({"detail":[{"basic":{"node_key":"n2"}}]})
                ]),
                &id,
                3
            ))
            .is_err());
        assert!(rt
            .block_on(fetch_nodes(
                &NodePages(vec![json!({"list":[],"pagination":{"has_more":true}})]),
                &id,
                3
            ))
            .is_err());
        assert!(rt
            .block_on(fetch_nodes(
                &NodePages(vec![json!({"list":[one],"pagination":{"has_more":true}})]),
                &id,
                1
            ))
            .is_err());
    }

    #[test]
    fn sent_auth_receipt_stops_queue_and_preserves_uncertain_guard_and_ledger() {
        for receipt in [
            ToolResultPayload::err("token expired"),
            ToolResultPayload::err("401 Unauthorized"),
            ToolResultPayload {
                structured: Some(json!({"success":false,"error":"invalid_token"})),
                text_blocks: vec!["success".into()],
                is_error: false,
            },
            ToolResultPayload { structured: Some(json!({"code":401,"message":"unauthorized"})), text_blocks: vec!["success".into()], is_error: false },
            ToolResultPayload { structured: None, text_blocks: vec![r#"{"code":401,"message":"unauthorized"}"#.into(), "log_id: abc".into()], is_error: false },
        ] {
            let (session, dir) = fixture();
            let fake = Arc::new(Fake {
                calls: Mutex::new(vec![]),
                fail_detail: AtomicBool::new(false),
                partial_page: AtomicBool::new(false),
                receipts: Mutex::new(vec![receipt]),
            });
            let installed = crate::remote::install_test_client(
                &session.config,
                &session.credential().unwrap(),
                Box::new(fake.clone()),
            );
            let mut plan = writable_plan(&session);
            let first = plan.view.targets[0].clone();
            let mut other = first.clone();
            other.id = "other".into();
            other.identity.node = "other".into();
            plan.view.targets.push(other);
            let sid = plan.view.session_id.clone();
            let result = plan
                .sync(&session, &sid, vec![change(&first.id), change("other")])
                .unwrap();
            assert_eq!(
                result.targets.iter().map(|r| r.result).collect::<Vec<_>>(),
                vec!["uncertain", "unsent"]
            );
            assert_eq!(result.write_requests, 1);
            assert!(plan.sync(&session, &sid, vec![change(&first.id)]).is_err());
            let records = session.store.recent_actions("p|story|1", 10).unwrap();
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].status, "unknown");
            assert!(!records[0].verified);
            assert!(!format!("{:?}", records[0]).contains("fixture-token"));
            drop(installed);
            drop(session);
            std::fs::remove_dir_all(dir).unwrap();
        }
        assert!(!explicit_auth_failure(&ToolResultPayload {
            structured: Some(json!({"success":false,"error":"permission denied"})),
            text_blocks: vec!["token expired".into()],
            is_error: false
        }));
        assert!(explicit_auth_failure(&ToolResultPayload {
            structured: Some(json!({"code":"invalid_token"})),
            text_blocks: vec![],
            is_error: false,
        }));
        for text in ["request 401 failed", r#"{"message":"401"}"#, r#"{"code":"401"}"#, r#"{"code":401} trailing"#] {
            assert!(!explicit_auth_failure(&ToolResultPayload::from_text(text)), "{text}");
        }
        assert!(!explicit_auth_failure(&ToolResultPayload {
            structured: Some(json!({"code":403})),
            text_blocks: vec![r#"{"code":401}"#.into()],
            is_error: false,
        }));
    }

    #[test]
    fn sent_rpc_errors_stop_only_for_explicit_auth_and_preserve_uncertainty() {
        for (error, stop) in [
            (BackendError::Tool { tool: "update_node".into(), code: Some(-32000), message: "invalid_token".into() }, true),
            (BackendError::Tool { tool: "update_node".into(), code: Some(-32000), message: "Token expired".into() }, true),
            (BackendError::Tool { tool: "update_node".into(), code: Some(401), message: "unauthorized".into() }, true),
            (BackendError::Tool { tool: "update_node".into(), code: Some(403), message: "permission denied".into() }, false),
            (BackendError::Tool { tool: "update_node".into(), code: Some(400), message: "business error".into() }, false),
            (BackendError::Tool { tool: "update_node".into(), code: Some(-32000), message: "permission denied".into() }, false),
        ] {
            let (session, dir) = fixture();
            let fake = Arc::new(Fake { calls: Mutex::new(vec![]), fail_detail: AtomicBool::new(false), partial_page: AtomicBool::new(false), receipts: Mutex::new(vec![ToolResultPayload::from_text("success")]) });
            let installed = crate::remote::install_test_client(&session.config, &session.credential().unwrap(), Box::new(ErrorThenSuccess { fake: fake.clone(), error: Mutex::new(Some(error)) }));
            let mut plan = writable_plan(&session);
            let first = plan.view.targets[0].clone();
            let mut same = first.clone(); same.id = "same".into();
            let mut other = first.clone(); other.id = "other".into(); other.identity.node = "other".into();
            plan.view.targets.extend([same, other]);
            let sid = plan.view.session_id.clone();
            let result = plan.sync(&session, &sid, vec![change(&first.id), change("same"), change("other")]).unwrap();
            assert_eq!(result.targets.iter().map(|r| r.result).collect::<Vec<_>>(), vec!["uncertain", "unsent", if stop { "unsent" } else { "accepted" }]);
            assert_eq!(result.write_requests, if stop { 1 } else { 2 });
            assert!(plan.sync(&session, &sid, vec![change(&first.id)]).is_err());
            let records = session.store.recent_actions("p|story|1", 10).unwrap();
            assert!(records.iter().any(|record| record.target == "n1|me" && record.status == "unknown" && !record.verified));
            drop(installed); drop(session); std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn transport_permission_rejection_keeps_baseline_and_allows_queue_and_retry() {
        let (session, dir) = fixture();
        let fake = Arc::new(Fake { calls: Mutex::new(vec![]), fail_detail: AtomicBool::new(false), partial_page: AtomicBool::new(false), receipts: Mutex::new(vec![ToolResultPayload::from_text("success"), ToolResultPayload::from_text("success"), ToolResultPayload::from_text("success")]) });
        let installed = crate::remote::install_test_client(&session.config, &session.credential().unwrap(), Box::new(ErrorThenSuccess { fake: fake.clone(), error: Mutex::new(Some(BackendError::Permission { detail: "insufficient scope".into() })) }));
        let mut plan = writable_plan(&session);
        let first = plan.view.targets[0].clone();
        let mut same = first.clone(); same.id = "same".into();
        let mut other = first.clone(); other.id = "other".into(); other.identity.node = "other".into();
        plan.view.targets.extend([same, other]);
        let sid = plan.view.session_id.clone();
        let result = plan.sync(&session, &sid, vec![change(&first.id), change("same"), change("other")]).unwrap();
        assert_eq!(result.targets.iter().map(|r| r.result).collect::<Vec<_>>(), vec!["failed", "accepted", "accepted"]);
        assert_eq!(result.write_requests, 3);
        assert_eq!(plan.view.targets[0].baseline, first.baseline);
        assert!(session.store.recent_actions("p|story|1", 10).unwrap().iter().any(|record| record.target == "n1|me" && record.status == "failed" && record.detail.as_deref() == Some("请求被权限拒绝")));
        let retry = plan.sync(&session, &sid, vec![change(&first.id)]).unwrap();
        assert_eq!(retry.targets[0].result, "accepted");
        assert_eq!(retry.write_requests, 1);
        drop(installed); drop(session); std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn existing_pending_workflow_action_prevents_planner_write() {
        let (session, dir) = fixture();
        let fake = Arc::new(Fake {
            calls: Mutex::new(vec![]),
            fail_detail: AtomicBool::new(false),
            partial_page: AtomicBool::new(false),
            receipts: Mutex::new(vec![]),
        });
        let installed = crate::remote::install_test_client(
            &session.config,
            &session.credential().unwrap(),
            Box::new(fake.clone()),
        );
        let mut plan = writable_plan(&session);
        let id = plan.view.targets[0].id.clone();
        let sid = plan.view.session_id.clone();
        assert!(session
            .store
            .begin_action(&crate::store::ActionRecord {
                request_id: "workflow-pending".into(),
                item_id: "p|story|1".into(),
                action_kind: "node_schedule".into(),
                target: "n1".into(),
                version: "v".into(),
                status: "pending".into(),
                verified: false,
                detail: None,
                created_at: 0,
                finished_at: None
            })
            .unwrap());
        let before = fake.calls.lock().unwrap().len();
        let result = plan.sync(&session, &sid, vec![change(&id)]).unwrap();
        assert_eq!(result.targets[0].result, "unsent");
        assert_eq!(result.write_requests, 0);
        assert_eq!(fake.calls.lock().unwrap().len(), before);
        drop(installed);
        drop(session);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn planner_waits_for_same_item_workflow_lock() {
        let (session, dir) = fixture();
        let fake = Arc::new(Fake {
            calls: Mutex::new(vec![]),
            fail_detail: AtomicBool::new(false),
            partial_page: AtomicBool::new(false),
            receipts: Mutex::new(vec![ToolResultPayload::from_text("success")]),
        });
        let installed = crate::remote::install_test_client(
            &session.config,
            &session.credential().unwrap(),
            Box::new(fake.clone()),
        );
        let mut plan = writable_plan(&session);
        let sid = plan.view.session_id.clone();
        let target = plan.view.targets[0].id.clone();
        let id = WorkItemId {
            project_key: Some("p".into()),
            work_item_type_key: Some("story".into()),
            work_item_id: "1".into(),
        };
        let guard = crate::remote::runtime()
            .unwrap()
            .block_on(crate::item_access::lock_workflow(&session.store, &id));
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            tx.send(
                plan.sync(&session, &sid, vec![change(&target)])
                    .unwrap()
                    .targets[0]
                    .result,
            )
            .unwrap();
            session
        });
        assert!(rx
            .recv_timeout(std::time::Duration::from_millis(150))
            .is_err());
        assert!(!fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|(tool, _)| tool == "update_node"));
        drop(guard);
        assert_eq!(
            rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap(),
            "accepted"
        );
        let session = thread.join().unwrap();
        drop(installed);
        drop(session);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn planner_lock_timeout_skips_unsent_target_and_processes_other_item() {
        let (session, dir) = fixture();
        let fake = Arc::new(Fake { calls: Mutex::new(vec![]), fail_detail: AtomicBool::new(false), partial_page: AtomicBool::new(false), receipts: Mutex::new(vec![ToolResultPayload::from_text("success"), ToolResultPayload::from_text("success")]) });
        let installed = crate::remote::install_test_client(&session.config, &session.credential().unwrap(), Box::new(fake.clone()));
        let mut plan = writable_plan(&session);
        let first = plan.view.targets[0].clone();
        let mut other = first.clone(); other.id = "other-item".into(); other.identity.item = "2".into();
        plan.view.targets.push(other);
        let sid = plan.view.session_id.clone();
        let id = WorkItemId { project_key: Some("p".into()), work_item_type_key: Some("story".into()), work_item_id: "1".into() };
        let guard = crate::remote::runtime().unwrap().block_on(crate::item_access::lock_workflow(&session.store, &id));
        let result = plan.sync_with_lock_timeout(&session, &sid, vec![change(&first.id), change("other-item")], std::time::Duration::from_millis(50)).unwrap();
        assert_eq!(result.targets.iter().map(|r| r.result).collect::<Vec<_>>(), vec!["unsent", "accepted"]);
        assert_eq!(result.write_requests, 1);
        assert_eq!(plan.view.targets[0].baseline, first.baseline);
        assert!(session.store.recent_actions("p|story|1", 10).unwrap().is_empty());
        drop(guard);
        let retry = plan.sync_with_lock_timeout(&session, &sid, vec![change(&first.id)], std::time::Duration::from_secs(1)).unwrap();
        assert_eq!(retry.targets[0].result, "accepted");
        drop(installed); drop(session); std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn omitempty_dates_and_multi_owner_doing_node_synthesize_personal_slots() {
        assert_eq!(date(&json!(0)), Some(String::new()));
        assert_eq!(date(&json!("0")), Some(String::new()));
        assert_eq!(date(&json!("   ")), Some(String::new()));
        assert_eq!(date(&Value::Null), Some(String::new()));

        let id = WorkItemId {
            project_key: Some("p".into()),
            work_item_type_key: Some("story".into()),
            work_item_id: "10".into(),
        };
        let node = json!({
            "basic": { "node_key": "n_multi", "name": "联调节点", "status": "doing" },
            "assignees": {
                "owners": [
                    { "user_key": "peer_a", "name": "同事甲", "avatar_url": "https://example.com/a.png" },
                    { "user_key": "me", "name": "测试本人", "avatar": { "avatar_72": "https://example.com/me.png" } }
                ]
            },
            "assignee_schedule_list": [
                {
                    "assignee": { "user_key": "peer_a", "name": "同事甲" },
                    "schedule_info": { "estimate_start_time": 1794499200000i64 }
                }
            ],
            "schedule": { "estimate_start_time": 1794499200000i64 }
        });
        let mut out = Vec::new();
        build_targets(
            &mut out,
            "sid",
            "conn",
            "me",
            &id,
            "多人联调事项",
            &BTreeSet::from(["a".into()]),
            &node,
        );
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].identity.scope, "personal");
        assert_eq!(out[0].identity.owner.as_deref(), Some("peer_a"));
        assert_eq!(out[0].baseline.start, "2026-11-13");
        assert_eq!(out[0].baseline.end, "");
        assert!(out[0].read_only_reason.is_some());
        assert_eq!(out[0].owners[0].avatar.as_deref(), Some("https://example.com/a.png"));

        assert_eq!(out[1].identity.scope, "personal");
        assert_eq!(out[1].identity.owner.as_deref(), Some("me"));
        assert_eq!(
            out[1].baseline,
            Dates {
                start: String::new(),
                end: String::new()
            }
        );
        assert!(out[1].read_only_reason.is_none());
        assert_eq!(out[1].owners[0].avatar.as_deref(), Some("https://example.com/me.png"));
    }

    #[test]
    fn sync_writes_both_start_and_end_dates_when_updating_single_endpoint() {
        let (session, dir) = fixture();
        let fake = Arc::new(Fake {
            calls: Mutex::new(vec![]),
            fail_detail: AtomicBool::new(false),
            partial_page: AtomicBool::new(false),
            receipts: Mutex::new(vec![ToolResultPayload::from_text("success")]),
        });
        let installed = crate::remote::install_test_client(
            &session.config,
            &session.credential().unwrap(),
            Box::new(fake.clone()),
        );
        let mut plan = writable_plan(&session);
        plan.view.targets[0].baseline = Dates {
            start: "2026-11-13".into(),
            end: "2026-11-14".into(),
        };
        let target_id = plan.view.targets[0].id.clone();
        let sid = plan.view.session_id.clone();
        let res = plan
            .sync(
                &session,
                &sid,
                vec![Change {
                    id: target_id,
                    start: "2026-11-13".into(),
                    end: "2026-11-20".into(),
                    cancel: false,
                }],
            )
            .unwrap();
        assert_eq!(res.targets[0].result, "accepted");
        let calls = fake.calls.lock().unwrap();
        let (_, args) = calls
            .iter()
            .find(|(tool, _)| tool == "update_node")
            .expect("update_node called");
        let sched = &args["schedules"][0];
        assert_eq!(sched["owners"], json!(["me"]));
        assert_eq!(
            sched["estimate_start_date"],
            json!(date_ms("2026-11-13").unwrap())
        );
        assert_eq!(
            sched["estimate_end_date"],
            json!(date_ms("2026-11-20").unwrap())
        );
        assert_eq!(sched["clear_schedule"], false);
        assert_eq!(sched["is_auto"], false);
        drop(calls);
        drop(installed);
        drop(session);
        std::fs::remove_dir_all(dir).unwrap();
    }

    struct StateFlowScenario {
        calls: Mutex<Vec<(String, Value)>>,
    }
    #[async_trait]
    impl TodoSource for Arc<StateFlowScenario> {
        async fn describe(&self) -> Result<ConnectionInfo, BackendError> {
            unreachable!()
        }
        async fn close(&mut self) {}
        async fn call_tool(
            &self,
            tool: &str,
            args: &Map<String, Value>,
        ) -> Result<ToolResultPayload, BackendError> {
            crate::mcp::record_schedule_rpc();
            self.calls
                .lock()
                .unwrap()
                .push((tool.into(), Value::Object(args.clone())));
            let v = match tool {
                "search_user_info" => json!([{"user_key":"me","name_cn":"测试本人"}]),
                "list_todo" => json!({
                    "list": [
                        {
                            "project_key": "p",
                            "work_item_info": { "work_item_id": "1", "work_item_type_key": "story", "work_item_name": "节点流需求" },
                            "node_info": { "node_name": "开发" }
                        },
                        {
                            "project_key": "p",
                            "work_item_info": { "work_item_id": "2", "work_item_type_key": "issue", "work_item_name": "前置过滤缺陷" },
                            "state_info": { "state_key": "state_open", "state_name": "待处理" }
                        },
                        {
                            "project_key": "p",
                            "work_item_info": { "work_item_id": "3", "work_item_type_key": "issue", "work_item_name": "兜底过滤缺陷" }
                        },
                        {
                            "project_key": "p",
                            "work_item_info": { "work_item_id": "4", "work_item_type_key": "story", "work_item_name": "已结束的需求" },
                            "node_info": { "node_name": "旧开发节点" }
                        }
                    ],
                    "total": 4
                }),
                "get_node_detail" => {
                    let wid = args["work_item_id"].as_str().unwrap_or_default();
                    if wid == "3" {
                        return Err(BackendError::Tool {
                            tool: "get_node_detail".into(),
                            code: Some(-32000),
                            message: "flow_absent: state flow item has no nodes".into(),
                        });
                    }
                    json!({
                        "list": [
                            {
                                "basic": { "node_key": "n1", "name": "开发", "status": "doing" },
                                "assignees": { "owners": [{ "user_key": "me", "name": "测试本人" }] },
                                "schedule": {}
                            }
                        ],
                        "pagination": { "has_more": false }
                    })
                }
                "get_workitem_brief" => {
                    let wid = args["work_item_id"].as_str().unwrap_or_default();
                    let (type_key, work_item_mod, name, fields) = match wid {
                        "1" => ("story", "节点流", "节点流需求", json!([])),
                        "4" => ("story", "节点流", "已结束的需求", json!([{"key": "finish_status", "value": "true"}])),
                        _ => ("issue", "状态流", "兜底过滤缺陷", json!([])),
                    };
                    json!({
                        "work_item_attribute": {
                            "work_item_id": wid,
                            "owned_project": { "key": "p", "simple_name": "example" },
                            "work_item_type": { "key": type_key },
                            "work_item_mod": work_item_mod,
                            "work_item_name": name
                        },
                        "work_item_fields": fields,
                        "pagination": { "has_more": false }
                    })
                }
                "list_node_field_config" => json!({
                    "list": [{ "field_key": "schedule", "field_type": "schedule" }],
                    "pagination": { "has_more": false }
                }),
                "get_transition_required" => json!({
                    "node_fields": [{ "field_key": "schedule" }]
                }),
                _ => panic!("unexpected tool {tool}"),
            };
            Ok(ToolResultPayload::from_json(v))
        }
    }

    #[test]
    fn state_flow_and_completed_items_are_skipped_without_node_detail_errors() {
        let (session, dir) = fixture();
        let fake = Arc::new(StateFlowScenario {
            calls: Mutex::new(vec![]),
        });
        let installed = crate::remote::install_test_client(
            &session.config,
            &session.credential().unwrap(),
            Box::new(fake.clone()),
        );
        let plan = ScheduleSession::load(&session).unwrap();
        assert_eq!(plan.view.failed_items, 0);
        assert!(plan.view.item_errors.is_empty());
        assert!(plan.view.sources.iter().all(|s| s.complete && s.error.is_none()));
        assert_eq!(plan.view.targets.len(), 1);
        assert_eq!(plan.view.targets[0].identity.item, "1");
        assert!(plan.view.targets[0].read_only_reason.is_none());
        let calls = fake.calls.lock().unwrap();
        // Item 2 is pre-filtered; item 4 is excluded by its detail despite having node records.
        let mut node_calls: Vec<_> = calls
            .iter()
            .filter(|(t, _)| t == "get_node_detail")
            .map(|(_, a)| a["work_item_id"].as_str().unwrap_or_default().to_string())
            .collect();
        node_calls.sort();
        assert_eq!(node_calls, vec!["1".to_string(), "3".to_string(), "4".to_string()]);
        drop(calls);
        drop(installed);
        drop(session);
        std::fs::remove_dir_all(dir).unwrap();
    }

    struct TieredPeopleScenario {
        calls: Mutex<Vec<(String, Value)>>,
        discover_pending: bool,
    }
    #[async_trait]
    impl TodoSource for Arc<TieredPeopleScenario> {
        async fn describe(&self) -> Result<ConnectionInfo, BackendError> {
            unreachable!()
        }
        async fn close(&mut self) {}
        async fn call_tool(
            &self,
            tool: &str,
            args: &Map<String, Value>,
        ) -> Result<ToolResultPayload, BackendError> {
            crate::mcp::record_schedule_rpc();
            self.calls
                .lock()
                .unwrap()
                .push((tool.into(), Value::Object(args.clone())));
            let v = match tool {
                "search_user_info" => {
                    if let Some(keys) = args.get("user_keys").and_then(Value::as_array) {
                        let mut out = Vec::new();
                        for key in keys.iter().filter_map(Value::as_str) {
                            match key {
                                "current_login_user()" => out.push(json!({
                                    "user_key": "me",
                                    "name_cn": "测试本人",
                                    "avatar_url": "https://example.com/me.png"
                                })),
                                "u_peer1" => out.push(json!({
                                    "user_key": "u_peer1",
                                    "name_cn": "缓存同事甲",
                                    "avatar_url": "https://example.com/p1.png"
                                })),
                                "u_peer2" => out.push(json!({
                                    "user_key": "u_peer2",
                                    "name_cn": "远端同事乙",
                                    "avatar_url": "https://example.com/p2.png"
                                })),
                                "u_peer3" => out.push(json!({
                                    "user_key": "u_peer3",
                                    "name_cn": "远端同事丙",
                                    "avatar": { "avatar_72": "https://example.com/p3.png" }
                                })),
                                _ => {}
                            }
                        }
                        json!(out)
                    } else {
                        json!([{
                            "user_key": "me",
                            "name_cn": "测试本人",
                            "avatar_url": "https://example.com/me.png"
                        }])
                    }
                }
                "list_todo" => json!({
                    "list": [
                        {
                            "project_key": "p",
                            "work_item_info": { "work_item_id": "1", "work_item_type_key": "story", "work_item_name": "核心事项" },
                            "node_info": { "node_name": "开发" }
                        }
                    ],
                    "total": 1
                }),
                "search_project_info" => json!({"projects":[],"pagination":{"has_more":false}}),
                "search_by_mql" => {
                    let row = |id, title| json!({"moql_field_list":[
                        {"key":"work_item_id","value":{"long_value":id}},
                        {"key":"name","value":{"string_value":title}}
                    ]});
                    if !self.discover_pending {
                        json!({"session_id":"empty","list":null,"data":{},"extra_info":null,"search_status_info":null})
                    } else if let Some(query) = args.get("mql").and_then(Value::as_str) {
                        assert!(query.contains("`current_status_operator` IN"));
                        assert!(query.contains("'X<id:u_peer3>'"));
                        assert!(!query.contains("'X<id:me>'"));
                        json!({"session_id":"cursor","list":[{"count":2,"group_infos":[{"group_id":"g"}]}],
                            "data":{"g":[row(1,"核心事项")]}})
                    } else {
                        assert_eq!(args["session_id"], "cursor");
                        assert_eq!(args["group_pagination_list"], json!([{"group_id":"g","page_num":2}]));
                        json!({"data":{"g":[row(4,"仅同事负责的待排需求")]}})
                    }
                }
                "get_node_detail" => {
                    let wid = args["work_item_id"].as_str().unwrap_or_default();
                    if wid == "1" {
                        json!({
                            "list": [
                                {
                                    "basic": { "node_key": "n1", "name": "开发", "status": "doing" },
                                    "assignees": {
                                        "owners": [
                                            { "user_key": "me" },
                                            { "user_key": "u_peer1" }
                                        ]
                                    },
                                    "assignee_schedule_list": [
                                        {
                                            "assignee": { "user_key": "me" },
                                            "schedule_info": { "estimate_start_time": 1794499200000i64, "estimate_finish_time": 1794585600000i64 }
                                        },
                                        {
                                            "assignee": { "user_key": "u_peer1" },
                                            "schedule_info": { "estimate_start_time": 1794499200000i64, "estimate_finish_time": 1794585600000i64 }
                                        }
                                    ],
                                    "schedule": {}
                                },
                                {
                                    "basic": { "node_key": "n2", "name": "测试", "status": "not_started" },
                                    "assignees": { "owners": [{ "user_key": "u_peer2" }] },
                                    "schedule": {}
                                }
                            ],
                            "pagination": { "has_more": false }
                        })
                    } else if wid == "2" {
                        json!({
                            "list": [
                                {
                                    "basic": { "node_key": "n_team", "name": "设计", "status": "doing" },
                                    "assignees": { "owners": [{ "user_key": "u_peer3" }] },
                                    "schedule": { "estimate_start_time": 1794499200000i64, "estimate_finish_time": 1794585600000i64 }
                                }
                            ],
                            "pagination": { "has_more": false }
                        })
                    } else if wid == "4" && self.discover_pending {
                        json!({"list":[{
                            "basic":{"node_key":"n_design","status":"doing","name":"后端方案设计"},
                            "assignees":{"owners":[{"user_key":"u_peer3"}]},
                            "assignee_schedule_list":[{"assignee":{"user_key":"u_peer3"},
                                "schedule_info":{"estimate_start_time":null,"estimate_finish_time":null}}],
                            "schedule":{"estimate_start_time":null,"estimate_finish_time":null}
                        }, {
                            "basic":{"node_key":"n_next","status":"not_started","name":"研发"},
                            "assignees":{"owners":[{"user_key":"u_peer3"}]},
                            "schedule":{"estimate_start_time":1794499200000i64,"estimate_finish_time":1794585600000i64}
                        }],"pagination":{"has_more":false}})
                    } else {
                        panic!("unexpected work_item_id {wid}")
                    }
                }
                "get_workitem_brief" => {
                    let wid = args["work_item_id"].as_str().unwrap_or_default();
                    json!({
                        "work_item_attribute": {
                            "work_item_id": wid,
                            "owned_project": { "key": "p", "simple_name": "example" },
                            "work_item_type": { "key": "story" },
                            "work_item_mod": "节点流",
                            "work_item_name": if wid == "1" { "核心事项" } else { "团队事项" }
                        },
                        "work_item_current_node": if wid == "4" {
                            json!([{"id":"n_design","actual_begin_time":"2026-11-16T14:15:54+08:00"}])
                        } else { json!([]) },
                        "work_item_fields": [],
                        "pagination": { "has_more": false }
                    })
                }
                "list_node_field_config" => json!({
                    "list": [{ "field_key": "schedule", "field_type": "schedule" }],
                    "pagination": { "has_more": false }
                }),
                "get_transition_required" => json!({
                    "node_fields": [{ "field_key": "schedule" }]
                }),
                "update_node" => json!("success"),
                _ => panic!("unexpected tool {tool}"),
            };
            Ok(ToolResultPayload::from_json(v))
        }
    }

    struct AssociatedStoriesScenario {
        calls: Mutex<Vec<(String, Value)>>,
        fail_secondary_space: bool,
        fail_first_nodes: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl TodoSource for Arc<AssociatedStoriesScenario> {
        async fn describe(&self) -> Result<ConnectionInfo, BackendError> { unreachable!() }
        async fn close(&mut self) {}
        async fn call_tool(
            &self, tool: &str, args: &Map<String, Value>,
        ) -> Result<ToolResultPayload, BackendError> {
            self.calls.lock().unwrap().push((tool.into(), Value::Object(args.clone())));
            let project = args.get("project_key").and_then(Value::as_str).unwrap_or_default();
            let done = project == "second";
            let state_flow = matches!(project, "state" | "state_without_dates");
            let response = match tool {
                "search_user_info" => json!([{"user_key":"me","name_cn":"测试账号"}]),
                "list_todo" => json!({"list":null,"total":0}),
                "search_project_info" if args["page_num"] == 1 => json!({
                    "projects":[{"project_key":"first","name":"测试空间一","simple_name":"first-alias"}],"pagination":{"has_more":true}
                }),
                "search_project_info" => json!({"projects":[
                    {"project_key":"second","name":"测试空间二"},{"project_key":"issues","name":"测试缺陷空间"},
                    {"project_key":"state","name":"测试状态流空间"},{"project_key":"state_without_dates","name":"测试空排期空间"}
                ],"pagination":{"has_more":false}}),
                "list_workitem_types" => json!({"list":[{"type_key":if project == "issues" {"issue"} else {"story"}}]}),
                "search_by_mql" => {
                    assert_ne!(project, "issues");
                    let query = args["mql"].as_str().unwrap();
                    if query.contains("all_participate_persons()") {
                        assert!(query.contains("current_login_user()"));
                        assert!(query.contains("`finish_status` FROM"));
                        assert!(!query.contains("AND `finish_status`"));
                        if done && self.fail_secondary_space {
                            return Err(BackendError::parse(tool, "测试空间读取失败"));
                        }
                        json!({"session_id":"cursor","list":[{"count":1,"group_infos":[{"group_id":"g"}]}],
                            "data":{"g":[{"moql_field_list":[
                                {"key":"work_item_id","value":{"long_value":4}},
                                {"key":"name","value":{"string_value":"测试关联需求"}},
                                {"key":"finish_status","value":{"bool_value":done}}
                            ]}]}})
                    } else {
                        assert!(query.contains("`current_status_operator` IN"));
                        json!({"session_id":"empty","list":null,"data":{},"extra_info":null,"search_status_info":null})
                    }
                }
                "get_workitem_brief" => json!({
                    "work_item_attribute":{"work_item_id":"4","work_item_name":"测试关联需求",
                        "owned_project":{"key":project},"work_item_type":{"key":"story"},
                        "work_item_mod":if state_flow {"状态流"} else {"节点流"},"finish_status":done},
                    "work_item_fields":if project == "state" {json!([
                        {"key":"schedule","value":{"start_time":"2026-11-16","end_time":"2026-11-17"}},
                        {"key":"field_project","name":"所属合集","value":[{"id":12,"name":"状态流项目"}]}
                    ])} else if project == "first" {json!([
                        {"key":"field_project","name":"所属项目","value":{"id":11,"name":"关联项目"}}
                    ])} else {json!([])},
                    "pagination":{"has_more":false}
                }),
                "get_node_detail" => {
                    assert!(!state_flow);
                    if project == "first" && self.fail_first_nodes.fetch_update(Ordering::SeqCst, Ordering::SeqCst,
                        |n| n.checked_sub(1)).is_ok() {
                        return Err(BackendError::Tool { tool: tool.into(), code: Some(429), message: "限流".into() });
                    }
                    let schedule = json!({"estimate_start_time":done.then_some(1794499200000i64),
                        "estimate_finish_time":done.then_some(1794585600000i64)});
                    json!({"list":[{
                        "basic":{"node_key":"n","name":"设计","status":if done {"finished"} else {"doing"}},
                        "assignees":{"owners":if done {json!([])} else {json!([{"user_key":"peer","name":"测试同事"}])}},
                        "schedule":schedule,
                        "assignee_schedule_list":if done {json!([{"assignee":null,"schedule_info":schedule}])} else {Value::Null}
                    }],"pagination":{"has_more":false}})
                }
                "list_node_field_config" => json!({"list":[{"field_key":"schedule","field_type":"schedule"}],"pagination":{"has_more":false}}),
                "get_transition_required" => json!({"node_fields":[{"field_key":"schedule"}]}),
                _ => panic!("unexpected tool {tool}"),
            };
            Ok(ToolResultPayload::from_json(response))
        }
    }

    #[test]
    fn people_schedule_loads_account_associations_without_todos_or_source_cache() {
        for fail_secondary_space in [false, true] {
            let (session, dir) = fixture();
            let fake = Arc::new(AssociatedStoriesScenario { calls: Mutex::new(Vec::new()), fail_secondary_space, fail_first_nodes: 0.into() });
            let installed = crate::remote::install_test_client(&session.config, &session.credential().unwrap(), Box::new(fake.clone()));
            let mut lazy = ScheduleSession::load_recent(&session, false).unwrap();
            assert!(lazy.view.targets.is_empty());
            assert!(!fake.calls.lock().unwrap().iter().any(|(tool, _)| tool == "search_project_info"));
            let sid = lazy.view.session_id.clone();
            lazy.load_people(&session, &sid).unwrap();
            let eager = ScheduleSession::load_recent(&session, true).unwrap();
            for schedule in [&lazy, &eager] {
                let pending = schedule.view.targets.iter().find(|target| target.identity.project == "first").unwrap();
                assert_eq!(schedule.view.space_names["first"], "测试空间一");
                assert_eq!(schedule.view.space_names["first-alias"], "测试空间一");
                assert_eq!(schedule.view.space_names["second"], "测试空间二");
                assert_eq!(pending.related_projects.as_ref().unwrap()[0].name, "关联项目");
                assert!(schedule.view.sources.iter().any(|source|
                    source.id == people::ASSOCIATED_SOURCE_ID && source.name == "人员排期关联需求"));
                assert!(pending.owners.iter().any(|owner| owner.id == "peer"));
                assert!(pending.baseline.start.is_empty() && pending.schedule_required);
                assert!(pending.people_only && pending.read_only_reason.is_some());
                assert_eq!(pending.item_closed, Some(false));
                let completed = schedule.view.targets.iter().find(|target| target.identity.project == "second");
                assert_eq!(completed.is_some(), !fail_secondary_space);
                if let Some(completed) = completed {
                    assert_eq!(completed.identity.item, pending.identity.item);
                    assert!(has_complete_schedule_dates(&completed.baseline));
                    assert!(completed.read_only_reason.is_some());
                    assert_eq!(completed.item_closed, Some(true));
                    assert_eq!(completed.identity.scope, "node");
                    assert!(completed.owners.is_empty() && !completed.unknown_owner);
                }
                assert!(schedule.view.item_errors.is_empty());
                let state = schedule.view.targets.iter().find(|target| target.identity.project == "state").unwrap();
                assert_eq!(state.related_projects.as_ref().unwrap()[0].name, "状态流项目");
                assert_eq!(state.baseline.start, "2026-11-16");
                assert!(state.identity.node.is_empty() && state.source_aggregate && state.read_only_reason.is_some());
                let unscheduled = schedule.view.targets.iter().find(|target| target.identity.project == "state_without_dates").unwrap();
                assert_eq!(unscheduled.related_projects.as_deref(), Some(&[][..]));
                assert!(unscheduled.baseline.start.is_empty() && !unscheduled.schedule_required);
                assert_eq!(unscheduled.item_closed, Some(false));
                assert_eq!(schedule.view.sources.iter().all(|source| source.complete), !fail_secondary_space);
            }
            let calls = fake.calls.lock().unwrap();
            assert_eq!(calls.iter().filter(|(tool, args)| tool == "get_workitem_brief" && args["project_key"] == "first").count(), 2);
            assert_eq!(calls.iter().filter(|(tool, args)| tool == "get_workitem_brief" && args["project_key"] == "second").count(), usize::from(!fail_secondary_space));
            drop(calls);
            assert!(session.store.query_items(&crate::store::ItemFilter::default()).unwrap().is_empty());
            drop(installed);
            drop(session);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn streamed_team_repair_keeps_successes_and_only_reopens_missing_item_details() {
        let (session, dir) = fixture();
        let fake = Arc::new(AssociatedStoriesScenario {
            calls: Mutex::default(), fail_secondary_space: false, fail_first_nodes: 3.into(),
        });
        let installed = crate::remote::install_test_client(&session.config, &session.credential().unwrap(), Box::new(fake.clone()));
        let early = std::sync::atomic::AtomicBool::new(false);
        let show = |batch: ScheduleProgress| {
            if fake.fail_first_nodes.load(Ordering::SeqCst) > 0 && batch.targets.iter().any(|r| r.identity.project == "state") {
                early.store(true, Ordering::SeqCst);
            }
        };
        let partial = ScheduleSession::load_recent_with_progress(&session, true, false, Some(&show)).unwrap();
        assert!(early.load(Ordering::SeqCst));
        assert_eq!(partial.view.item_errors.len(), 1);
        let associated = partial.view.sources.iter().find(|s| s.id == people::ASSOCIATED_SOURCE_ID).unwrap();
        assert!(!associated.complete && associated.error.is_none());
        let scope = people_cache_scope(&session).unwrap();
        save_cached_people(&session, &scope, &partial.view, 1);
        assert!(!read_cached_people(&session).unwrap().unwrap()["targets"].as_array().unwrap().is_empty());
        fake.calls.lock().unwrap().clear();
        let recovered = ScheduleSession::load_recent_with_progress(&session, true, true, Some(&show)).unwrap();
        assert!(recovered.view.item_errors.is_empty());
        assert!(recovered.view.sources.iter().all(|s| s.complete));
        let requests = fake.calls.lock().unwrap();
        let brief: Vec<_> = requests.iter().filter(|(tool, _)| tool == "get_workitem_brief").map(|(_, a)| a["project_key"].as_str()).collect();
        assert_eq!(brief, [Some("first")]);
        assert_eq!(requests.iter().filter(|(tool, _)| tool == "get_node_detail").count(), 1);
        drop(requests);
        drop(installed);
        drop(session);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn people_read_discovers_pending_story_outside_local_sources() {
        let (mut session, dir) = fixture();
        session.config.sources.push(crate::model::source::WorkSource {
            id: "team_stories".into(),
            kind: crate::model::source::SourceKind::WorkItemType {
                project_key: Some("p".into()), type_key: Some("story".into()),
            },
            enabled: true, todo: None, association_rule: None,
        });
        let run = session.store.begin_run("work_item_type", Some("p"), crate::store::RunTrigger::Manual, Some("team_stories"), 1).unwrap();
        let cached = crate::model::domain::WorkItem {
            id: WorkItemId { project_key: Some("p".into()), work_item_type_key: Some("story".into()), work_item_id: "2".into() },
            project_name: None, name: Some("团队事项".into()),
            flow: crate::model::domain::FlowInfo { kind: crate::model::domain::FlowKind::Node, node_name: None,
                node_state_key: None, start_state_key_name: None, end_state_key_name: None },
            schedule: Default::default(), raw_json: "{}".into(),
        };
        session.store.upsert_items(run, &[cached], 1).unwrap();
        let fake = Arc::new(TieredPeopleScenario {
            calls: Mutex::new(vec![]),
            discover_pending: true,
        });
        let installed = crate::remote::install_test_client(&session.config, &session.credential().unwrap(), Box::new(fake.clone()));
        let mut lazy = ScheduleSession::load_recent(&session, false).unwrap();
        assert!(!fake.calls.lock().unwrap().iter().any(|(tool, _)| tool == "search_by_mql"));
        let sid = lazy.view.session_id.clone();
        lazy.load_people(&session, &sid).unwrap();
        let eager = ScheduleSession::load_recent(&session, true).unwrap();
        for plan in [&lazy, &eager] {
            let matches: Vec<_> = plan.view.targets.iter().filter(|target| target.identity.item == "4").collect();
            assert_eq!(matches.len(), 1);
            let target = matches[0];
            assert_eq!(target.identity.owner.as_deref(), Some("u_peer3"));
            assert_eq!(target.node_status, "doing");
            assert!(target.baseline.start.is_empty() && target.baseline.end.is_empty());
            assert!(target.people_only && target.schedule_required && target.read_only_reason.is_some());
            assert_eq!(target.node_started_at_ms, Some(1794809754000));
            assert!(plan.view.sources.iter().all(|source| source.complete));
        }
        assert_eq!(session.store.query_items(&crate::store::ItemFilter::default()).unwrap().len(), 1);
        let calls = fake.calls.lock().unwrap();
        assert_eq!(calls.iter().filter(|(tool, args)| tool == "get_node_detail" && args["work_item_id"] == "1").count(), 2);
        drop(calls);
        drop(installed);
        drop(session);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn tiered_load_mine_and_load_people_preserve_baselines_and_backfill_names_and_avatars() {
        let (mut session, dir) = fixture();
        session.config.sources.push(crate::model::source::WorkSource {
            id: "team_stories".into(),
            kind: crate::model::source::SourceKind::WorkItemType {
                project_key: Some("p".into()),
                type_key: Some("story".into()),
            },
            enabled: true,
            todo: None,
            association_rule: None,
        });
        let run = session
            .store
            .begin_run("work_item_type", Some("p"), crate::store::RunTrigger::Manual, Some("team_stories"), 10)
            .unwrap();
        let team_item = crate::model::domain::WorkItem {
            id: WorkItemId {
                project_key: Some("p".into()),
                work_item_type_key: Some("story".into()),
                work_item_id: "2".into(),
            },
            project_name: Some("示例空间".into()),
            name: Some("团队事项".into()),
            flow: crate::model::domain::FlowInfo {
                kind: crate::model::domain::FlowKind::Node,
                node_name: Some("设计".into()),
                node_state_key: None,
                start_state_key_name: None,
                end_state_key_name: None,
            },
            schedule: crate::model::domain::Schedule::default(),
            raw_json: "{}".into(),
        };
        let state_item = crate::model::domain::WorkItem {
            id: WorkItemId {
                project_key: Some("p".into()),
                work_item_type_key: Some("issue".into()),
                work_item_id: "3".into(),
            },
            project_name: Some("示例空间".into()),
            name: Some("缺陷状态流".into()),
            flow: crate::model::domain::FlowInfo {
                kind: crate::model::domain::FlowKind::State,
                node_name: None,
                node_state_key: Some("open".into()),
                start_state_key_name: None,
                end_state_key_name: None,
            },
            schedule: crate::model::domain::Schedule::default(),
            raw_json: "{}".into(),
        };
        session
            .store
            .upsert_items(run, &[team_item, state_item], 10)
            .unwrap();
        let ctx = crate::creation::account_context_for_key(&session, "me").unwrap();
        session
            .store
            .save_creation_people(
                &ctx,
                "p",
                &BTreeMap::from([("u_peer1".to_string(), "缓存同事甲".to_string())]),
            )
            .unwrap();

        let fake = Arc::new(TieredPeopleScenario {
            calls: Mutex::new(vec![]),
            discover_pending: false,
        });
        let installed = crate::remote::install_test_client(
            &session.config,
            &session.credential().unwrap(),
            Box::new(fake.clone()),
        );

        let mut plan = ScheduleSession::load_mine(&session).unwrap();
        assert!(!plan.view.people_loaded);
        assert_eq!(plan.view.current_user, "me");
        assert_eq!(plan.view.current_user_name, "测试本人");
        assert_eq!(
            plan.view.current_user_avatar.as_deref(),
            Some("https://example.com/me.png")
        );
        assert_eq!(plan.view.targets.len(), 1);
        // 未打开人员排期时，同一事项的其他节点负责人已有头像；团队来源仍延迟读取。
        for (id, avatar) in [("u_peer1", "https://example.com/p1.png"), ("u_peer2", "https://example.com/p2.png")] {
            let person = plan.view.people.iter().find(|p| p.project == "p" && p.person.id == id).unwrap();
            assert_eq!(person.connection, plan.view.connection);
            assert_eq!(person.person.avatar.as_deref(), Some(avatar));
        }
        assert!(!plan.view.people.iter().any(|p| p.person.id == "u_peer3"));
        assert!(!fake.calls.lock().unwrap().iter().any(|(tool, args)| tool == "get_node_detail" && args["work_item_id"] == "2"));
        let my_target_before = plan.view.targets[0].clone();
        assert_eq!(my_target_before.identity.owner.as_deref(), Some("me"));
        assert_eq!(my_target_before.owners[0].name, "测试本人");
        assert_eq!(
            my_target_before.owners[0].avatar.as_deref(),
            Some("https://example.com/me.png")
        );

        let sid = plan.view.session_id.clone();
        plan.load_people(&session, &sid).unwrap();
        assert!(plan.view.people_loaded);
        assert_eq!(plan.view.targets[0].id, my_target_before.id);
        assert_eq!(plan.view.targets[0].baseline, my_target_before.baseline);
        assert_eq!(plan.view.targets.len(), 4);

        let peer1 = plan
            .view
            .targets
            .iter()
            .find(|t| t.identity.owner.as_deref() == Some("u_peer1"))
            .expect("peer1 target");
        assert_eq!(peer1.owners[0].name, "缓存同事甲");
        assert_eq!(
            peer1.owners[0].avatar.as_deref(),
            Some("https://example.com/p1.png")
        );

        let peer2 = plan
            .view
            .targets
            .iter()
            .find(|t| t.identity.node == "n2")
            .expect("peer2 target");
        assert_eq!(peer2.owners[0].name, "远端同事乙");
        assert_eq!(
            peer2.owners[0].avatar.as_deref(),
            Some("https://example.com/p2.png")
        );

        let peer3 = plan
            .view
            .targets
            .iter()
            .find(|t| t.identity.item == "2")
            .expect("peer3 target");
        assert_eq!(peer3.owners[0].name, "远端同事丙");
        assert_eq!(
            peer3.owners[0].avatar.as_deref(),
            Some("https://example.com/p3.png")
        );

        let cached_people = session.store.creation_people(&ctx, "p").unwrap();
        assert_eq!(cached_people.get("u_peer2").map(String::as_str), Some("远端同事乙"));
        assert_eq!(cached_people.get("u_peer3").map(String::as_str), Some("远端同事丙"));

        // Verify idempotency of load_people
        let calls_before_repeat = fake.calls.lock().unwrap().len();
        plan.load_people(&session, &sid).unwrap();
        assert_eq!(fake.calls.lock().unwrap().len(), calls_before_repeat);
        assert!(plan.view.sources.iter().any(|s| s.id == "team_stories" && s.complete));

        drop(installed);
        drop(session);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn load_mine_includes_related_non_todo_items_and_backfills_coowner_and_numeric_names() {
        assert!(needs_real_name("u_any", "123456"));
        assert!(needs_real_name("1000000000000123456", "1000000000000123456"));
        assert!(!needs_real_name("u_any", "张工"));
        assert_eq!(
            user_name(&json!({"user_key": "u_any", "name": "123456", "name_cn": "真实同事"})),
            "真实同事"
        );

        let (mut session, dir) = fixture();
        session.config.sources.push(crate::model::source::WorkSource {
            id: "my_participated".into(),
            kind: crate::model::source::SourceKind::WorkItemType {
                project_key: Some("p".into()),
                type_key: Some("story".into()),
            },
            enabled: true,
            todo: None,
            association_rule: None,
        });
        let run = session
            .store
            .begin_run(
                "work_item_type",
                Some("p"),
                crate::store::RunTrigger::Manual,
                Some("my_participated"),
                20,
            )
            .unwrap();
        let related_item = crate::model::domain::WorkItem {
            id: WorkItemId {
                project_key: Some("p".into()),
                work_item_type_key: Some("story".into()),
                work_item_id: "2".into(),
            },
            project_name: Some("示例空间".into()),
            name: Some("我参与的需求".into()),
            flow: crate::model::domain::FlowInfo {
                kind: crate::model::domain::FlowKind::Node,
                node_name: Some("设计".into()),
                node_state_key: None,
                start_state_key_name: None,
                end_state_key_name: None,
            },
            schedule: crate::model::domain::Schedule::default(),
            raw_json: r#"{"owners":["me","u_peer3"]}"#.into(),
        };
        session
            .store
            .upsert_items(run, &[related_item], 20)
            .unwrap();

        let fake = Arc::new(TieredPeopleScenario {
            calls: Mutex::new(vec![]),
            discover_pending: false,
        });
        let installed = crate::remote::install_test_client(
            &session.config,
            &session.credential().unwrap(),
            Box::new(fake.clone()),
        );

        let plan = ScheduleSession::load_mine(&session).unwrap();
        assert!(!plan.view.people_loaded);
        assert!(plan.view.sources.iter().any(|s| s.id == "a" && s.complete));
        drop(installed);
        drop(session);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn schedule_config_without_pagination_and_historical_completed_nodes_preserve_active_doing_editability() {
        struct UnpaginatedConfigAndHistoryScenario {
            fake: Arc<Fake>,
        }
        #[async_trait]
        impl TodoSource for UnpaginatedConfigAndHistoryScenario {
            async fn describe(&self) -> Result<ConnectionInfo, BackendError> {
                unreachable!()
            }
            async fn close(&mut self) {}
            async fn call_tool(
                &self,
                tool: &str,
                args: &Map<String, Value>,
            ) -> Result<ToolResultPayload, BackendError> {
                match tool {
                    "list_node_field_config" => {
                        crate::mcp::record_schedule_rpc();
                        self.fake
                            .calls
                            .lock()
                            .unwrap()
                            .push((tool.into(), Value::Object(args.clone())));
                        assert!(
                            args.get("page_num").is_none(),
                            "list_node_field_config first call should not require page_num"
                        );
                        Ok(ToolResultPayload::from_json(json!({
                            "list": [{ "field_key": "schedule", "field_type": "schedule" }]
                        })))
                    }
                    "get_node_detail" => {
                        crate::mcp::record_schedule_rpc();
                        self.fake
                            .calls
                            .lock()
                            .unwrap()
                            .push((tool.into(), Value::Object(args.clone())));
                        Ok(ToolResultPayload::from_json(json!({
                            "list": [
                                {
                                    "basic": { "node_key": "n_hist", "name": "需求评审", "status": "done" },
                                    "assignees": { "owners": [{ "user_key": "me", "name": "本人" }] },
                                    "assignee_schedule_list": [{
                                        "assignee": { "user_key": "me", "name": "本人" },
                                        "schedule_info": {
                                            "estimate_start_time": 1794326400000i64,
                                            "estimate_finish_time": 1794412800000i64
                                        }
                                    }]
                                },
                                {
                                    "basic": { "node_key": "n_active", "name": "方案开发", "status": "DOING" },
                                    "assignees": { "owners": [{ "user_key": "me", "name": "本人" }] },
                                    "assignee_schedule_list": [{
                                        "assignee": { "user_key": "me", "name": "本人" },
                                        "schedule_info": {
                                            "estimate_start_time": 1794499200000i64,
                                            "estimate_finish_time": 1794585600000i64
                                        }
                                    }]
                                },
                                {
                                    "basic": { "node_key": "n_future", "name": "上线验收", "status": "not_started" },
                                    "assignees": { "owners": [{ "user_key": "me", "name": "本人" }] },
                                    "schedule": { "estimate_start_time": null, "estimate_finish_time": null }
                                }
                            ]
                        })))
                    }
                    _ => self.fake.call_tool(tool, args).await,
                }
            }
        }

        let (session, dir) = fixture();
        let fake = Arc::new(Fake {
            calls: Mutex::new(vec![]),
            fail_detail: AtomicBool::new(false),
            partial_page: AtomicBool::new(false),
            receipts: Mutex::new(vec![]),
        });
        let installed = crate::remote::install_test_client(
            &session.config,
            &session.credential().unwrap(),
            Box::new(UnpaginatedConfigAndHistoryScenario { fake }),
        );

        let plan = ScheduleSession::load_mine(&session).unwrap();
        assert!(plan.view.sources.iter().all(|s| s.complete));
        assert_eq!(plan.view.failed_items, 0);
        assert!(plan.view.item_errors.is_empty());
        assert_eq!(plan.view.targets.len(), 3);

        let hist = &plan.view.targets[0];
        assert_eq!(hist.node_name, "需求评审");
        assert_eq!(hist.node_status, "done");
        assert_eq!(hist.node_order, 0);
        assert!(!hist.schedule_required);
        assert_eq!(
            hist.read_only_reason.as_deref(),
            Some("该节点已流转完成，排期仅供查看")
        );
        assert!(!incomplete_target(hist));

        let active = &plan.view.targets[1];
        assert_eq!(active.node_name, "方案开发");
        assert_eq!(active.node_status, "doing");
        assert_eq!(active.node_order, 1);
        assert!(active.schedule_required);
        assert_eq!(active.read_only_reason, None);

        let future = &plan.view.targets[2];
        assert_eq!(future.node_name, "上线验收");
        assert_eq!(future.node_status, "not_started");
        assert_eq!(future.node_order, 2);
        assert!(!future.schedule_required);
        assert_eq!(
            future.read_only_reason.as_deref(),
            Some("当前连接尚未验证此状态的排期写入")
        );

        drop(installed);
        drop(session);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn doing_nodes_determine_schedule_required_on_demand_across_mine_and_people_loads() {
        struct TransitionRequiredScenario {
            calls: Mutex<Vec<(String, Value)>>,
        }
        #[async_trait]
        impl TodoSource for Arc<TransitionRequiredScenario> {
            async fn describe(&self) -> Result<ConnectionInfo, BackendError> {
                unreachable!()
            }
            async fn close(&mut self) {}
            async fn call_tool(
                &self,
                tool: &str,
                args: &Map<String, Value>,
            ) -> Result<ToolResultPayload, BackendError> {
                crate::mcp::record_schedule_rpc();
                self.calls
                    .lock()
                    .unwrap()
                    .push((tool.into(), Value::Object(args.clone())));
                let v = match tool {
                    "search_user_info" => json!([{
                        "user_key": "me",
                        "name_cn": "测试本人",
                        "avatar_url": "https://example.com/me.png"
                    }]),
                    "list_todo" => json!({
                        "list": [{
                            "project_key": "p",
                            "work_item_info": {
                                "work_item_id": "1",
                                "work_item_type_key": "story",
                                "work_item_name": "测试需求"
                            },
                            "node_info": { "node_name": "方案设计" }
                        }],
                        "total": 1
                    }),
                    "get_workitem_brief" => json!({
                        "work_item_attribute": {
                            "work_item_id": "1",
                            "owned_project": { "key": "p", "simple_name": "example" },
                            "work_item_type": { "key": "story" },
                            "work_item_mod": "节点流",
                            "work_item_name": "测试需求"
                        },
                        "work_item_fields": [],
                        "pagination": { "has_more": false }
                    }),
                    "list_node_field_config" => json!({
                        "list": [{ "field_key": "schedule", "field_type": "schedule" }]
                    }),
                    "get_node_detail" => json!({
                        "list": [
                            {
                                "basic": { "node_key": "n_scheduled", "name": "已排期节点", "status": "doing" },
                                "assignees": { "owners": [{ "user_key": "me", "name_cn": "测试本人" }] },
                                "assignee_schedule_list": [{
                                    "assignee": { "user_key": "me", "name_cn": "测试本人" },
                                    "schedule_info": {
                                        "estimate_start_time": 1794499200000i64,
                                        "estimate_finish_time": 1794585600000i64
                                    }
                                }]
                            },
                            {
                                "basic": { "node_key": "n_need_sched", "name": "方案设计", "status": "doing" },
                                "assignees": { "owners": [{ "user_key": "me", "name_cn": "测试本人" }] },
                                "schedule": {}
                            },
                            {
                                "basic": { "node_key": "n_no_sched", "name": "代码合入", "status": "doing" },
                                "assignees": { "owners": [{ "user_key": "me", "name_cn": "测试本人" }] },
                                "schedule": {}
                            },
                            {
                                "basic": { "node_key": "n_peer_need", "name": "同行评审", "status": "doing" },
                                "assignees": { "owners": [{ "user_key": "u_peer_a", "name_cn": "同事甲" }] },
                                "schedule": {}
                            },
                            {
                                "basic": { "node_key": "n_peer_optional", "name": "版本标记", "status": "doing" },
                                "assignees": { "owners": [{ "user_key": "u_peer_b", "name_cn": "同事乙" }] },
                                "schedule": {}
                            }
                        ]
                    }),
                    "search_project_info" => json!({"projects":[],"pagination":{"has_more":false}}),
                    "search_by_mql" => json!({"session_id":"empty","list":null,"data":{},"extra_info":null,"search_status_info":null}),
                    "get_transition_required" => {
                        let state_key = args["state_key"].as_str().unwrap_or_default();
                        match state_key {
                            "n_need_sched" => json!({
                                "node_fields": [
                                    { "field_key": "schedule", "field_type_key": "schedule", "finished": false }
                                ]
                            }),
                            "n_no_sched" => json!({
                                "node_fields": [
                                    { "field_key": "release_version", "field_name": "上车版本", "finished": false }
                                ]
                            }),
                            "n_peer_need" => json!({
                                "node_fields": [
                                    { "field_key": "schedule", "not_finished_owner": ["u_peer_a"], "finished": false }
                                ]
                            }),
                            "n_peer_optional" => json!({}),
                            other => panic!("unexpected get_transition_required for {other}"),
                        }
                    }
                    _ => panic!("unexpected tool {tool}"),
                };
                Ok(ToolResultPayload::from_json(v))
            }
        }

        let (session, dir) = fixture();
        assert!(!node_requires_schedule(
            &json!({"node_fields":[{"field_key":"schedule","finished":true,"not_finished_owner":["u_other"]}]}),
            Some("me")
        ));
        let nested_constraints = json!({
            "node_fields": [{
                "field_key": "group_sched",
                "not_finished_owner": ["me", "u_peer_a"],
                "sub_field": [{
                    "field_key": "estimate_start_date",
                    "not_finished_owner": ["me"]
                }]
            }]
        });
        assert!(node_requires_schedule(&nested_constraints, Some("me")));
        assert!(!node_requires_schedule(&nested_constraints, Some("u_peer_a")));
        assert!(!node_requires_schedule(&nested_constraints, Some("u_peer_b")));

        let fake = Arc::new(TransitionRequiredScenario {
            calls: Mutex::new(vec![]),
        });
        let installed = crate::remote::install_test_client(
            &session.config,
            &session.credential().unwrap(),
            Box::new(fake.clone()),
        );

        let mut plan = ScheduleSession::load_mine(&session).unwrap();
        assert!(!plan.view.people_loaded);
        assert_eq!(plan.view.targets.len(), 3);

        let scheduled = plan
            .view
            .targets
            .iter()
            .find(|t| t.identity.node == "n_scheduled")
            .unwrap();
        assert!(scheduled.schedule_required);

        let need_sched = plan
            .view
            .targets
            .iter()
            .find(|t| t.identity.node == "n_need_sched")
            .unwrap();
        assert!(need_sched.schedule_required);

        let no_sched = plan
            .view
            .targets
            .iter()
            .find(|t| t.identity.node == "n_no_sched")
            .unwrap();
        assert!(!no_sched.schedule_required);

        // Verify load_mine only queried get_transition_required for unscheduled mine doing nodes
        let mine_req_nodes: BTreeSet<String> = fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(tool, _)| tool == "get_transition_required")
            .map(|(_, args)| args["state_key"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            mine_req_nodes,
            BTreeSet::from(["n_need_sched".to_owned(), "n_no_sched".to_owned()])
        );

        // Now load_people should query get_transition_required only for the colleague doing nodes
        let sid = plan.view.session_id.clone();
        plan.load_people(&session, &sid).unwrap();
        assert!(plan.view.people_loaded);
        assert_eq!(plan.view.targets.len(), 5);

        let peer_need = plan
            .view
            .targets
            .iter()
            .find(|t| t.identity.node == "n_peer_need")
            .unwrap();
        assert!(peer_need.schedule_required);

        let peer_optional = plan
            .view
            .targets
            .iter()
            .find(|t| t.identity.node == "n_peer_optional")
            .unwrap();
        assert!(!peer_optional.schedule_required);

        let all_req_calls: Vec<String> = fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(tool, _)| tool == "get_transition_required")
            .map(|(_, args)| args["state_key"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(all_req_calls.len(), 4);
        assert!(!all_req_calls.contains(&"n_scheduled".to_owned()));

        drop(installed);
        drop(session);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
