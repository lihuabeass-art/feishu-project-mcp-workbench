import type { WorkflowAction } from "./types";

type Field = WorkflowAction["fields"][number];

export type ScheduleDatePair = { start: Field; end: Field };

// 排期字段按写入路由中的负责人 ID 配对，不按显示名称猜测归属。
export function scheduleDatePairs(fields: Field[]): ScheduleDatePair[] {
  const groups = new Map<string | null, Partial<ScheduleDatePair>>();
  for (const field of fields) {
    if (field.kind !== "date" || field.read_only || field.editor) continue;
    try {
      const route = JSON.parse(field.key)?.Schedule;
      if (!route || (route.owner !== null && typeof route.owner !== "string"))
        continue;
      const endpoint =
        route.property === "estimate_start_date"
          ? "start"
          : route.property === "estimate_end_date"
            ? "end"
            : null;
      if (!endpoint) continue;
      const pair = groups.get(route.owner) ?? {};
      pair[endpoint] = field;
      groups.set(route.owner, pair);
    } catch {
      // 普通日期及无法确认写入范围的字段保留独立控件。
    }
  }
  return [...groups.values()].flatMap((pair) =>
    pair.start && pair.end && pair.start.scope === pair.end.scope
      ? [{ start: pair.start, end: pair.end }]
      : [],
  );
}

export interface RequiredAssigneeGroup {
  owners: string[];
  fields: string[];
}

export interface RequiredFieldsSummary {
  general: string[];
  assigneeGroups: RequiredAssigneeGroup[];
  totalCount: number;
}

function schedulePairName(start: Field): string {
  const raw =
    start.scope === "assignee" && start.owner?.trim() && start.column?.trim()
      ? start.column.trim()
      : start.label.trim();
  const stripped = raw.replace(/\s*开始日期$/, "").trim();
  return stripped || "排期";
}

// 归并必填项预览：配对的排期起止日期合为一项，按负责人归拢重复字段，避免长串铺开。
export function summarizeRequiredFields(
  fields: Field[],
): RequiredFieldsSummary | null {
  const required = fields.filter((field) => field.required);
  if (required.length === 0) return null;

  const pairs = scheduleDatePairs(required);
  const pairedStarts = new Set(pairs.map((pair) => pair.start.key));
  const pairedEnds = new Set(pairs.map((pair) => pair.end.key));

  const general: string[] = [];
  const byField = new Map<string, string[]>();

  for (const field of required) {
    if (pairedEnds.has(field.key)) continue;
    const isPaired = pairedStarts.has(field.key);
    const owner = field.scope === "assignee" ? field.owner?.trim() : undefined;
    const column = field.scope === "assignee" ? field.column?.trim() : undefined;
    if (owner && column) {
      const name = isPaired ? schedulePairName(field) : column;
      const owners = byField.get(name) ?? [];
      if (!owners.includes(owner)) owners.push(owner);
      byField.set(name, owners);
    } else {
      const name = isPaired
        ? schedulePairName(field)
        : field.label.trim() || field.label;
      if (!general.includes(name)) general.push(name);
    }
  }

  const groupMap = new Map<string, RequiredAssigneeGroup>();
  for (const [name, owners] of byField) {
    const key = owners.join("\0");
    let group = groupMap.get(key);
    if (!group) {
      group = { owners, fields: [] };
      groupMap.set(key, group);
    }
    group.fields.push(name);
  }

  const assigneeGroups = [...groupMap.values()];
  const totalCount =
    general.length +
    assigneeGroups.reduce((sum, group) => sum + group.fields.length, 0);
  return { general, assigneeGroups, totalCount };
}

export interface OwnerTable {
  key: string;
  columns: string[];
  owners: string[];
  cells: Record<string, Field>;
  hints: string[];
}

export type FieldSegment =
  | { kind: "field"; field: Field; showHint: boolean }
  | { kind: "owners"; table: OwnerTable };

export const ownerCell = (owner: string, column: string) =>
  `${owner}\n${column}`;

// 侧栏较窄，每张表最多两列，日期与数值分表以保证输入框宽度。
const MAX_COLUMNS = 2;

export function layoutFields(fields: Field[]): FieldSegment[] {
  const grouped = fields.filter(
    (field) => field.scope === "assignee" && field.owner && field.column,
  );
  const owners = [...new Set(grouped.map((field) => field.owner!))];
  const tables: Array<OwnerTable & { date: boolean }> = [];
  if (owners.length > 1) {
    for (const field of grouped) {
      const column = field.column!;
      const date = field.kind === "date";
      let table = tables.find((candidate) =>
        candidate.columns.includes(column),
      );
      if (!table) {
        const last = tables[tables.length - 1];
        if (last && last.date === date && last.columns.length < MAX_COLUMNS) {
          table = last;
        } else {
          table = {
            key: column,
            columns: [],
            owners: [],
            cells: {},
            hints: [],
            date,
          };
          tables.push(table);
        }
        table.columns.push(column);
      }
      table.cells[ownerCell(field.owner!, column)] = field;
      if (field.hint && !table.hints.includes(field.hint))
        table.hints.push(field.hint);
    }
    for (const table of tables) {
      table.owners = owners.filter((owner) =>
        table.columns.some((column) => table.cells[ownerCell(owner, column)]),
      );
    }
  }
  const inTable = new Set(
    tables.flatMap((table) =>
      Object.values(table.cells).map((field) => field.key),
    ),
  );
  const segments: FieldSegment[] = [];
  let placed = false;
  for (const field of fields) {
    if (!inTable.has(field.key)) {
      segments.push({ kind: "field", field, showHint: !!field.hint });
    } else if (!placed) {
      placed = true;
      for (const table of tables) segments.push({ kind: "owners", table });
    }
  }
  // 相邻字段说明相同时只在最后一项下方展示一次。
  segments.forEach((segment, index) => {
    const next = segments[index + 1];
    if (
      segment.kind === "field" &&
      next?.kind === "field" &&
      next.field.hint === segment.field.hint
    )
      segment.showHint = false;
  });
  return segments;
}
