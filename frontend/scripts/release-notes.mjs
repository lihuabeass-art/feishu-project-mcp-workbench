import { execFileSync } from "node:child_process";
import { appendFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { parseArgs } from "node:util";
import { resolveVersion, versionFromTag } from "./version.mjs";

const repository = fileURLToPath(new URL("../../", import.meta.url));

function git(cwd, ...args) {
  return execFileSync("git", args, { cwd, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"], maxBuffer: 16 * 1024 * 1024 }).trim();
}

function parts(version) {
  const value = version.split("+")[0];
  const separator = value.indexOf("-");
  return {
    core: (separator < 0 ? value : value.slice(0, separator)).split(".").map(BigInt),
    pre: separator < 0 ? [] : value.slice(separator + 1).split("."),
  };
}

export function compareVersions(left, right) {
  const a = parts(left), b = parts(right);
  for (let i = 0; i < 3; i++) {
    if (a.core[i] !== b.core[i]) return a.core[i] > b.core[i] ? 1 : -1;
  }
  if (!a.pre.length || !b.pre.length) return a.pre.length === b.pre.length ? 0 : a.pre.length ? -1 : 1;
  for (let i = 0; i < Math.max(a.pre.length, b.pre.length); i++) {
    const x = a.pre[i], y = b.pre[i];
    if (x === undefined || y === undefined) return x === y ? 0 : x === undefined ? -1 : 1;
    if (x === y) continue;
    const numericX = /^\d+$/.test(x), numericY = /^\d+$/.test(y);
    if (numericX && numericY) return BigInt(x) > BigInt(y) ? 1 : -1;
    if (numericX !== numericY) return numericX ? -1 : 1;
    return x > y ? 1 : -1;
  }
  return 0;
}

function releaseTarget(cwd, env, tag) {
  const version = resolveVersion({ cwd, release: true, env: tag ? { ...env, FSTODO_RELEASE_TAG: tag } : env });
  const tags = git(cwd, "tag", "--points-at", "HEAD").split(/\r?\n/).filter((value) => versionFromTag(value) === version);
  return { version, tag: tag || env.FSTODO_RELEASE_TAG || (env.GITHUB_REF_TYPE === "tag" ? env.GITHUB_REF_NAME : tags.find((value) => value === `v${version}`) || tags[0]) };
}

function previousRelease(cwd, version, previousTag, commit) {
  const tags = git(cwd, "tag", "--merged", commit).split(/\r?\n/).filter(Boolean);
  if (previousTag) {
    const previousVersion = versionFromTag(previousTag);
    if (!tags.includes(previousTag) || !previousVersion || compareVersions(previousVersion, version) >= 0) {
      throw new Error("比较起点必须是当前历史可达、且版本号小于本次版本的 tag");
    }
    return previousTag;
  }
  const stable = !parts(version).pre.length;
  const candidates = tags.filter((tag) => {
    const value = versionFromTag(tag);
    return value && compareVersions(value, version) < 0 && (!stable || !parts(value).pre.length);
  });
  candidates.sort((a, b) => compareVersions(versionFromTag(b), versionFromTag(a)) || a.localeCompare(b));
  return candidates[0] || null;
}

const DEFERRED_SCHEDULE_SHA = "061ef97d76a1d04dd0fb83184105aecdcfde4d7c";

const SCHEDULE_HIGHLIGHT_070 = [
  "## 重点功能：事项安排",
  "全新开放「事项安排」排期规划工作台，从已启用来源汇总待办与参与事项的节点排期，集中完成查看、规划、核对与同步：",
  [
    "- **三栏排期工作台**：提供左侧可折叠待排与跨周池、中部单周／双周甘特时间轴、右侧常驻排期检查器，支持「仅看可排期」筛选与跨周定位。",
    "- **我的排期与按人查看**：从已启用的待办与参与来源读取事项及节点排期，支持切换按团队成员查看并补全人员实名与头像；按流程必填配置识别需排期节点，自动过滤无需新排的无日期节点及已结束、状态流事项。",
    "- **多节点同排与快捷改期**：支持待排卡片拖拽入周、撤回待排，以及今日、近两日、本周、下周、顺延一天的自然日快捷排期；同一事项下本人的多节点合并同行展示、重叠日期自动分轨，清晰区分当前可排的进行中节点与只读的历史已流转节点。",
    "- **云端差异核对与安全同步**：按「本次新增」「本次修改」「沿用云端」分类统计并支持提交前二次确认、逐项撤回与还原云端基线；内置后台静默预加载、跨页签会话复用与未同步草稿离开确认保护。",
  ].join("\n"),
].join("\n\n");

const surpriseNotes = "一个小惊喜\n";

function notesAt(cwd, target, previousTag) {
  const { commit } = target;
  const previous = previousRelease(cwd, target.version, previousTag, commit);
  const date = git(cwd, "show", "-s", "--format=%cs", commit);
  if (target.version === "0.8.8") {
    return { version: target.version, tag: target.tag, previousTag: previous, commit, date, markdown: surpriseNotes };
  }
  if (!previous) {
    const introduction = target.tag
      ? git(cwd, "show", `${commit}:docs/first-release-notes.md`)
      : readFileSync(join(cwd, "docs/first-release-notes.md"), "utf8").trim();
    const label = parts(target.version).pre.length ? "首个预览版本" : "首个正式版本";
    const markdown = `# FSTODO ${target.version}\n\n${label}，${introduction}\n`;
    return { version: target.version, tag: target.tag, previousTag: null, commit, date, markdown };
  }
  const previousCommit = previous ? git(cwd, "rev-parse", `refs/tags/${previous}^{commit}`) : null;
  const range = previousCommit ? `${previousCommit}..${commit}` : commit;
  const commits = git(cwd, "log", "--reverse", "--no-merges", "--format=%H%x1f%s%x1e", range, "--")
    .split("\x1e").map((entry) => entry.trim()).filter(Boolean).map((entry) => {
      const [sha, subject] = entry.split("\x1f");
      return { sha, subject };
    });
  if (target.version === "0.7.0" && versionFromTag(previous) === "0.6.7" && !commits.some((entry) => entry.sha === DEFERRED_SCHEDULE_SHA)) {
    try {
      git(cwd, "merge-base", "--is-ancestor", DEFERRED_SCHEDULE_SHA, commit);
      const subject = git(cwd, "show", "-s", "--format=%s", DEFERRED_SCHEDULE_SHA);
      if (subject) commits.unshift({ sha: DEFERRED_SCHEDULE_SHA, subject });
    } catch {
      // Fixture repositories without the 0.6.7 deferred commit keep their own commit list.
    }
  }
  const groups = new Map([["新增功能", []], ["问题修复", []], ["体验优化", []], ["维护与文档", []], ["其他变化", []]]);
  for (const { sha, subject } of commits) {
    // 0.6.7 暂不展示尚未开放的事项安排功能。
    if (target.version === "0.6.7" && sha === DEFERRED_SCHEDULE_SHA) continue;
    const match = /^(\w+)(?:\([^)]+\))?!?:\s*(.+)$/.exec(subject);
    const type = match?.[1], text = match?.[2] || subject;
    if (type === "chore") continue;
    const group = type === "feat" ? "新增功能" : type === "fix" ? "问题修复" : ["perf", "refactor", "style"].includes(type) ? "体验优化" : ["docs", "test", "build", "ci"].includes(type) ? "维护与文档" : "其他变化";
    groups.get(group).push(text);
  }
  const hasScheduleHighlight = target.version === "0.7.0" && commits.some(({ subject }) => /\(事项安排\)!?:/.test(subject));
  const sections = [
    ...(hasScheduleHighlight ? [SCHEDULE_HIGHLIGHT_070] : []),
    ...[...groups].filter(([, entries]) => entries.length).map(([title, entries]) => `## ${title}\n\n${entries.map((entry) => `- ${entry}`).join("\n")}`),
  ];
  const markdown = [
    `# FSTODO ${target.version}`,
    `提交日期：${date}`,
    previous ? `比较起点：${previous}` : "首次版本记录：当前提交的完整历史。",
    sections.length ? sections.join("\n\n") : "当前范围没有需要展示的变更。",
  ].filter(Boolean).join("\n\n") + "\n";
  return { version: target.version, tag: target.tag, previousTag: previous, commit, date, markdown };
}

function historicalTargets(cwd, current) {
  const tags = git(cwd, "tag", "--merged", current?.commit || "HEAD").split(/\r?\n/).filter(Boolean);
  const versions = new Set();
  return tags.map((tag) => ({ tag, version: versionFromTag(tag) }))
    .filter(({ version }) => version && (!current || compareVersions(version, current.version) < 0))
    .sort((a, b) => compareVersions(b.version, a.version) || a.tag.localeCompare(b.tag))
    .filter(({ version }) => {
      if (versions.has(version)) return false;
      versions.add(version);
      return true;
    })
    .map((target) => ({ ...target, commit: git(cwd, "rev-parse", `refs/tags/${target.tag}^{commit}`) }));
}

export function generateReleaseNotes({ cwd = repository, env = process.env, version, tag, previousTag } = {}) {
  if (version && tag) throw new Error("版本预览与已打 tag 的构建不能同时指定");
  const target = version ? { version: versionFromTag(version), tag: null } : releaseTarget(cwd, env, tag);
  if (!target.version) throw new Error("请先由用户指定有效版本号，例如 0.5.0 或 0.5.0-beta.1");
  const notes = notesAt(cwd, { ...target, commit: git(cwd, "rev-parse", "HEAD") }, previousTag);
  return { ...notes, history: historicalTargets(cwd, notes).map((entry) => notesAt(cwd, entry)) };
}

export function loadBuildReleaseNotes({ cwd = repository, env = process.env } = {}) {
  const target = releaseTarget(cwd, env);
  if (!env.FSTODO_RELEASE_NOTES_FILE) return generateReleaseNotes({ cwd, env, tag: target.tag });
  const notes = JSON.parse(readFileSync(resolve(cwd, env.FSTODO_RELEASE_NOTES_FILE), "utf8"));
  if (notes.version !== target.version || notes.tag !== target.tag || notes.commit !== git(cwd, "rev-parse", "HEAD") || typeof notes.markdown !== "string" || !notes.markdown.trim()) {
    throw new Error("变更记录与当前 tag、版本号或提交不一致，不能用于本次构建");
  }
  const history = historicalTargets(cwd, notes);
  if (notes.history !== undefined && (!Array.isArray(notes.history) || notes.history.length !== history.length || history.some((entry, index) => {
    const saved = notes.history[index];
    return !saved || saved.version !== entry.version || saved.tag !== entry.tag || saved.commit !== entry.commit || typeof saved.markdown !== "string" || !saved.markdown.trim();
  }))) {
    throw new Error("历史版本记录与当前 tag 的可达版本不一致，不能用于本次构建");
  }
  if ([notes, ...(notes.history ?? [])].some((entry) => entry.version === "0.8.8" && entry.markdown !== surpriseNotes)) {
    throw new Error("0.8.8 更新说明不一致，请重新生成构建记录");
  }
  return { ...notes, history: notes.history ?? history.map((entry) => notesAt(cwd, entry)) };
}

export function appReleaseNotes({ cwd = repository, env = process.env } = {}) {
  const version = resolveVersion({ cwd, env });
  if (env.FSTODO_RELEASE_NOTES_FILE) return loadBuildReleaseNotes({ cwd, env });
  try {
    const target = releaseTarget(cwd, env);
    if (target.version === version) return generateReleaseNotes({ cwd, env, tag: target.tag });
  } catch {
    // Untagged development and source archives have no published release notes.
  }
  let history = [];
  try {
    history = historicalTargets(cwd).map((entry) => notesAt(cwd, entry));
  } catch {
    // Source archives without Git metadata can still open the development UI.
  }
  return { version, tag: null, previousTag: null, commit: null, date: null, markdown: "这是开发版本，正式版本的更新记录将在发版构建时生成。", history };
}

export function writeReleaseArtifacts({ cwd = repository, env = process.env, output = join(cwd, "artifacts/release") } = {}) {
  const notes = loadBuildReleaseNotes({ cwd, env });
  mkdirSync(output, { recursive: true });
  const notesFile = join(output, "release.json");
  writeFileSync(notesFile, JSON.stringify(notes, null, 2) + "\n");
  writeFileSync(join(output, "RELEASE_NOTES.md"), notes.markdown);
  return { notes, notesFile };
}

if (process.argv[1] && pathToFileURL(resolve(process.argv[1])).href === import.meta.url) {
  try {
    const { values } = parseArgs({ options: { version: { type: "string" }, tag: { type: "string" }, "previous-tag": { type: "string" }, output: { type: "string" }, "github-output": { type: "string" } } });
    if (values.output && (values.version || values["previous-tag"])) throw new Error("预览参数不能用于正式构建输出；构建从当前 tag 自动确定版本与比较起点");
    if (values.output) {
      const env = values.tag ? { ...process.env, FSTODO_RELEASE_TAG: values.tag } : process.env;
      const { notes } = writeReleaseArtifacts({ env, output: resolve(values.output) });
      if (values["github-output"]) appendFileSync(values["github-output"], `version=${notes.version}\ntag=${notes.tag}\n`);
      console.log(`已生成 FSTODO ${notes.version} 的变更记录`);
    } else {
      console.log(generateReleaseNotes({ version: values.version, tag: values.tag, previousTag: values["previous-tag"] }).markdown);
    }
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
