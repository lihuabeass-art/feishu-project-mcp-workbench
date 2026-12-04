import { useEffect, useRef, useState, type ReactNode } from "react";
import { cachedItemDetail, refreshItemDetail } from "./api";
import { BusinessField } from "./BusinessField";
import { ExternalLink } from "./ExternalLink";
import { ArrowUpRight } from "lucide-react";
import { fieldName, isEmpty } from "./detailFields";
import { typeColorStyle } from "./model";
import { useDetailFieldIdentity } from "./useDetailFieldIdentity";
import type { ItemDetail, LinkedStory } from "./types";

const LINKED_STORY_FIELD = "_field_linked_story";

const isInspectorField = (field: ItemDetail["data"]["work_item_fields"][number]) =>
  ["需求编号", "代码版本号"].includes(field.name?.trim() || "");

function fallbackLinkedStories(fields: ItemDetail["data"]["work_item_fields"]): LinkedStory[] {
  const seen = new Set<string>();
  const stories: LinkedStory[] = [];
  for (const field of fields) {
    if (field.key !== LINKED_STORY_FIELD || !field.value || typeof field.value !== "object") continue;
    const entries = Array.isArray(field.value) ? field.value : [field.value];
    for (const entry of entries) {
      if (!entry || typeof entry !== "object") continue;
      const record = entry as Record<string, unknown>;
      const rawId = record.id;
      const id = typeof rawId === "string" ? rawId.trim() : typeof rawId === "number" ? String(rawId) : "";
      if (!id || seen.has(id)) continue;
      seen.add(id);
      const rawName = record.name ?? record.title ?? record.label;
      const name = typeof rawName === "string" && rawName.trim() ? rawName.trim() : id;
      stories.push({ id, name, url: null });
    }
  }
  return stories;
}

export function ScheduleDescription({ project, type, item, connection, heading, itemUrl, hideItemLink, onItemUrlChange, needsRemoteCheck }: {
  project: string;
  type: string;
  item: string;
  connection: string;
  heading?: ReactNode;
  itemUrl?: string | null;
  hideItemLink?: boolean;
  onItemUrlChange?: (url: string | undefined) => void;
  needsRemoteCheck?: boolean;
}) {
  const itemIdentity = JSON.stringify([connection, project, type, item]);
  const [state, setState] = useState<{
    identity: string;
    detail: ItemDetail | null;
    detailUrl?: string;
    loading: boolean;
    failed: boolean;
  }>({ identity: itemIdentity, detail: null, detailUrl: undefined, loading: true, failed: false });
  const [attempt, setAttempt] = useState(0);
  const activeState = state.identity === itemIdentity
    ? state
    : { identity: itemIdentity, detail: null, detailUrl: undefined, loading: true, failed: false };
  const { detail, detailUrl, loading, failed } = activeState;
  const fields = detail?.data.work_item_fields ?? [];
  const identities = useDetailFieldIdentity(fields, connection, project, type, !!detail);
  const current = useRef({ identity: itemIdentity, detail, detailUrl, keys: identities.descriptions, itemUrl, onItemUrlChange });
  current.current = { identity: itemIdentity, detail, detailUrl, keys: identities.descriptions, itemUrl, onItemUrlChange };
  useEffect(() => {
    let active = true;
    const id = { project_key: project, work_item_type_key: type, work_item_id: item };
    setState((prev) => prev.identity === itemIdentity
      ? { ...prev, loading: true, failed: false }
      : { identity: itemIdentity, detail: null, detailUrl: undefined, loading: true, failed: false });
    void (async () => {
      let cached: ItemDetail | null = null;
      try {
        cached = await cachedItemDetail(id);
        if (active && cached) {
          const cachedUrl = cached.item_url || undefined;
          setState((prev) => {
            const base = prev.identity === itemIdentity
              ? prev
              : { identity: itemIdentity, detail: null, detailUrl: undefined, loading: true, failed: false };
            return { ...base, detailUrl: base.detailUrl ?? cachedUrl, detail: base.detail ?? cached };
          });
        }
      } catch { /* 缓存不可用时仍尝试读取云端。 */ }
      try {
        const fresh = await refreshItemDetail(id);
        const previous = (current.current.identity === itemIdentity ? current.current.detail : null) || cached;
        const cachedFields = previous?.data.work_item_fields.filter((field) =>
          isInspectorField(field) || field.key === LINKED_STORY_FIELD || current.current.keys.includes(field.key) || field.key === "description" || ["需求说明", "缺陷描述", "缺陷说明", "事项说明"].includes(field.name?.trim() || "")) ?? [];
        const incomplete = cachedFields.some((field) =>
          !fresh.data.work_item_fields.some((next) => next.key === field.key && next.value !== undefined));
        if (active) {
          const freshUrl = fresh.item_url || undefined;
          setState((prev) => {
            const base = prev.identity === itemIdentity
              ? prev
              : { identity: itemIdentity, detail: cached, detailUrl: cached?.item_url || undefined, loading: true, failed: false };
            return incomplete
              ? { ...base, detailUrl: freshUrl ?? base.detailUrl, failed: true }
              : { ...base, detail: fresh, detailUrl: freshUrl, failed: false };
          });
        }
      } catch {
        if (active) {
          setState((prev) => {
            const base = prev.identity === itemIdentity
              ? prev
              : { identity: itemIdentity, detail: cached, detailUrl: cached?.item_url || undefined, loading: true, failed: false };
            return { ...base, failed: true };
          });
        }
      } finally {
        if (active) {
          setState((prev) => prev.identity === itemIdentity ? { ...prev, loading: false } : prev);
        }
      }
    })();
    return () => { active = false; };
  }, [itemIdentity, project, type, item, connection, attempt]);
  const descriptions = fields.filter((field) => identities.descriptions.includes(field.key));
  const inspectorFields = fields.filter(isInspectorField).sort((a, b) =>
    Number(a.name?.trim() === "代码版本号") - Number(b.name?.trim() === "代码版本号"));
  const linkedStories = type === "issue" ? (detail?.linked_stories ?? fallbackLinkedStories(fields)) : [];
  const title = type === "story" ? "需求说明" : type === "issue" ? "缺陷描述" : "事项说明";
  const href = itemUrl || detailUrl;
  useEffect(() => {
    current.current.onItemUrlChange?.(href);
  }, [href, itemIdentity]);
  const linkedStoriesNode = linkedStories.length > 0 && (
    <div className="schedule-linked-stories" aria-label="所属需求" style={typeColorStyle("story")}>
      <span className="schedule-linked-stories-label">所属需求</span>
      <div className="schedule-linked-stories-list">
        {linkedStories.map((story) =>
          story.url ? (
            <ExternalLink key={story.id} href={story.url} title={`在浏览器打开关联需求：${story.name}`}>
              <span className="schedule-linked-story-dot" aria-hidden="true" />
              <span className="schedule-linked-story-name">{story.name}</span>
              <ArrowUpRight size={12} aria-hidden="true" />
            </ExternalLink>
          ) : (
            <span key={story.id} className="schedule-linked-story-text" title={story.name}>
              <span className="schedule-linked-story-dot" aria-hidden="true" />
              <span className="schedule-linked-story-name">{story.name}</span>
            </span>
          ),
        )}
      </div>
    </div>
  );
  return <>
  {heading && <div className="schedule-editor-heading">
    {heading}
    {!hideItemLink && href && <div className="schedule-editor-actions workflow-manual-fill detail-item-link">
      <ExternalLink href={href} title="在浏览器打开飞书事项">打开飞书事项 <ArrowUpRight size={13} aria-hidden="true" /></ExternalLink>
    </div>}
    {linkedStoriesNode}
  </div>}
  {!heading && linkedStoriesNode}
  <section className="schedule-description" aria-label={title}>
    <strong>{title}</strong>
    {descriptions.map((field, index) => <div key={`${field.key}-${index}`}>
      {descriptions.length > 1 && <b>{field.name || title}</b>}
      {field.value === undefined ? <p className="hint">详情未返回该字段的内容，可在飞书中查看。</p> : isEmpty(field.value) ? <p className="hint">该字段为空。</p> :
        <BusinessField value={field.value} itemId={detail!.id} fieldKey={field.key} />}
    </div>)}
    {!descriptions.length && <p className="hint">{loading ? "正在读取说明…" : failed ? "暂时无法读取说明。" : "详情未返回已识别的说明字段，可在飞书中查看。"}</p>}
    {failed && <p className="hint">{detail ? "暂时无法获取最新事项信息，已保留缓存。" : "请稍后重试。"} <button type="button" className="secondary" onClick={() => setAttempt((value) => value + 1)}>重试</button></p>}
  </section>
  {inspectorFields.length > 0 && <dl className="schedule-inspector-fields" aria-label="事项信息">
    {inspectorFields.map((field, index) => <div key={`${field.key}-${index}`}>
      <dt>{fieldName(field)}</dt>
      <dd>{field.value === undefined ? <span className="hint">详情未返回该字段的内容，可在飞书中查看。</span> :
        isEmpty(field.value) ? <span className="hint">未填写</span> :
          <BusinessField value={field.value} itemId={detail!.id} fieldKey={field.key} />}</dd>
    </div>)}
  </dl>}
  {needsRemoteCheck && !href && !loading && <p>无法确认飞书事项链接，请在飞书中按事项名称查找并核对。</p>}
  </>;
}
