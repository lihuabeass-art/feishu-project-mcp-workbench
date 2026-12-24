import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { test } from "node:test";
import { appReleaseNotes, compareVersions, generateReleaseNotes, loadBuildReleaseNotes, writeReleaseArtifacts } from "./release-notes.mjs";
import { resolveVersion } from "./version.mjs";

function fixture(t) {
  const prefix = join(tmpdir(), "fstodo-notes-");
  const cwd = mkdtempSync(prefix);
  t.after(() => {
    assert.ok(resolve(cwd).startsWith(resolve(prefix)));
    rmSync(cwd, { recursive: true, force: true });
  });
  const git = (...args) => execFileSync("git", args, { cwd, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).trim();
  git("init", "--initial-branch=main");
  mkdirSync(join(cwd, "docs"));
  writeFileSync(join(cwd, "docs/first-release-notes.md"), readFileSync(new URL("../../docs/first-release-notes.md", import.meta.url), "utf8"));
  git("add", "docs/first-release-notes.md");
  let head;
  const commit = (message) => {
    const tree = git("write-tree");
    head = git("-c", "user.name=Release Test", "-c", "user.email=release@example.invalid", "commit-tree", tree, ...(head ? ["-p", head] : []), "-m", message);
    git("update-ref", "refs/heads/main", head);
    return head;
  };
  commit("chore: 初始化测试项目");
  return { cwd, git, commit, notes: (options = {}) => generateReleaseNotes({ cwd, env: {}, ...options }) };
}

test("语义版本按数字与预发布标识排序，不受 tag 字典顺序影响", () => {
  for (const [left, right] of [["1.9.0", "1.10.0"], ["1.0.0-beta.2", "1.0.0-beta.10"], ["1.0.0-beta-x.1", "1.0.0"], ["1.0.0-1", "1.0.0-alpha"], ["1.0.0-alpha", "1.0.0-alpha.1"]]) {
    assert.equal(compareVersions(left, right), -1);
    assert.equal(compareVersions(right, left), 1);
  }
  assert.equal(compareVersions("1.0.0+one", "1.0.0+two"), 0);
});

test("0.8.8 在预览、正式构建和历史记录中只展示一个小惊喜", (t) => {
  const f = fixture(t);
  f.git("tag", "v0.8.7");
  const commit = f.commit("feat: 不应展示的内容");
  assert.equal(f.notes({ version: "0.8.8" }).markdown, "一个小惊喜\n");
  f.git("tag", "v0.8.8");
  const release = f.notes({ tag: "v0.8.8" });
  assert.equal(release.markdown, "一个小惊喜\n");
  assert.equal(release.previousTag, "v0.8.7");
  assert.equal(release.commit, commit);
  f.commit("fix: 后续修复");
  const next = f.notes({ version: "0.8.9" });
  assert.equal(next.history[0].markdown, release.markdown);
  assert.match(next.markdown, /后续修复/);
});

test("复用构建记录时拒绝当前或历史版本中不一致的 0.8.8 正文", (t) => {
  const f = fixture(t);
  for (const tag of ["v0.8.8", "v0.8.9"]) {
    f.commit("feat: 示例");
    f.git("tag", tag);
    const { notes, notesFile } = writeReleaseArtifacts({ cwd: f.cwd, env: {} });
    const load = () => loadBuildReleaseNotes({ cwd: f.cwd, env: { FSTODO_RELEASE_NOTES_FILE: notesFile } });
    assert.deepEqual(load(), notes);
    (tag === "v0.8.8" ? notes : notes.history[0]).markdown = "旧正文";
    writeFileSync(notesFile, JSON.stringify(notes));
    assert.throws(load, /0\.8\.8 更新说明不一致/);
  }
});

test("用户指定版本只生成预览，不创建 tag 或改动工作区", (t) => {
  const f = fixture(t);
  f.commit("feat(work): 新增个人清单");
  const notes = f.notes({ version: "0.5.0" });
  assert.equal(notes.version, "0.5.0");
  assert.equal(notes.tag, null);
  assert.match(notes.markdown, /首个正式版本/);
  assert.match(notes.markdown, /汇总飞书待办、已办和参与事项/);
  assert.doesNotMatch(notes.markdown, /新增个人清单|提交日期|首次版本记录|SQLite|DPAPI|CLI/);
  const prerelease = f.notes({ version: "0.5.0-beta.1" });
  assert.match(prerelease.markdown, /首个预览版本/);
  assert.doesNotMatch(prerelease.markdown, /正式版本/);
  assert.equal(f.git("tag", "--list"), "");
  assert.equal(f.git("status", "--porcelain"), "");
  assert.throws(() => f.notes(), /版本 tag/);
});

test("更新记录排除普通、带范围和带感叹号的 chore，并保留功能与修复", (t) => {
  const f = fixture(t);
  f.git("tag", "v0.4.6");
  f.commit("chore(release): 调整编译流程");
  f.commit("chore!: 更新维护配置");
  f.commit("chore(test)!: 对齐回归断言");
  const maintenance = f.notes({ version: "0.4.7" });
  assert.match(maintenance.markdown, /当前范围没有需要展示的变更/);
  assert.doesNotMatch(maintenance.markdown, /初始化测试项目|调整编译流程|更新维护配置|对齐回归断言|## 维护与文档/);
  f.commit("feat: 支持离线更新记录");
  f.commit("fix: 保留草稿输入");
  f.git("tag", "v0.4.7");
  const notes = f.notes();
  assert.match(notes.markdown, /新增功能\n\n- 支持离线更新记录/);
  assert.match(notes.markdown, /问题修复\n\n- 保留草稿输入/);
  assert.doesNotMatch(notes.markdown, /初始化测试项目|调整编译流程|更新维护配置|对齐回归断言/);
});

test("正式版比较上一个正式 tag，包含预发布期间的变化并正确选择 1.10 而非 1.9", (t) => {
  const f = fixture(t);
  f.git("-c", "user.name=Release Test", "-c", "user.email=release@example.invalid", "tag", "-a", "v1.9.0", "-m", "first release");
  writeFileSync(join(f.cwd, "docs/first-release-notes.md"), "仅供后续版本的新介绍。\n");
  f.git("add", "docs/first-release-notes.md");
  f.commit("fix: 已发布的旧修复");
  f.git("tag", "v1.10.0");
  f.git("tag", "1.10.0");
  f.commit("feat: 新增版本记录");
  f.git("tag", "v1.11.0-beta.1");
  f.commit("fix: 修复版本展示");
  f.git("tag", "v1.11.0");
  const notes = f.notes();
  assert.equal(notes.previousTag, "1.10.0");
  assert.match(notes.markdown, /新增版本记录/);
  assert.match(notes.markdown, /修复版本展示/);
  assert.doesNotMatch(notes.markdown, /已发布的旧修复/);
  assert.doesNotMatch(notes.markdown, /https?:\/\//);
  assert.deepEqual(notes.history.map((entry) => entry.version), ["1.11.0-beta.1", "1.10.0", "1.9.0"]);
  const [beta, old, first] = notes.history;
  assert.match(beta.markdown, /新增版本记录/);
  assert.doesNotMatch(beta.markdown, /修复版本展示|已发布的旧修复/);
  assert.match(old.markdown, /已发布的旧修复/);
  assert.doesNotMatch(old.markdown, /新增版本记录|修复版本展示/);
  assert.equal(old.commit, f.git("rev-parse", "v1.10.0^{commit}"));
  assert.match(first.markdown, /首个正式版本/);
  assert.match(first.markdown, /汇总飞书待办、已办和参与事项/);
  assert.doesNotMatch(first.markdown, /仅供后续版本的新介绍/);
  assert.equal(first.previousTag, null);
  assert.equal(f.git("status", "--porcelain"), "");
});

test("预发布比较上一个较低版本，忽略不在当前历史中的 tag", (t) => {
  const f = fixture(t);
  const rootCommit = f.git("rev-parse", "HEAD");
  f.git("tag", "v1.0.0");
  f.commit("feat: 测试版功能");
  f.git("tag", "v1.1.0-beta.1");
  const unrelatedTree = f.git("rev-parse", `${rootCommit}^{tree}`);
  const other = f.git("-c", "user.name=Release Test", "-c", "user.email=release@example.invalid", "commit-tree", unrelatedTree, "-p", rootCommit, "-m", "other branch");
  f.git("tag", "v1.1.0-beta.9", other);
  f.commit("fix: 第二轮测试修复");
  f.git("tag", "v1.1.0-beta.10");
  const notes = f.notes();
  assert.equal(notes.previousTag, "v1.1.0-beta.1");
  assert.doesNotMatch(notes.markdown, /测试版功能/);
  assert.match(notes.markdown, /第二轮测试修复/);
  assert.deepEqual(notes.history.map((entry) => entry.version), ["1.1.0-beta.1", "1.0.0"]);
  assert.throws(() => f.notes({ version: "1.2.0", previousTag: "v1.1.0-beta.9" }), /当前历史可达/);
});

test("本机和 CI 从相同 tag 生成一致记录，可复用快照并拒绝版本或提交不一致", (t) => {
  const f = fixture(t);
  f.git("tag", "v2.0.0");
  const { notes, notesFile } = writeReleaseArtifacts({ cwd: f.cwd, env: {} });
  assert.deepEqual(generateReleaseNotes({ cwd: f.cwd, env: { FSTODO_RELEASE_TAG: "v2.0.0" } }), notes);
  assert.equal(readFileSync(join(f.cwd, "artifacts/release/RELEASE_NOTES.md"), "utf8"), notes.markdown);
  const env = { FSTODO_RELEASE_NOTES_FILE: notesFile };
  assert.deepEqual(loadBuildReleaseNotes({ cwd: f.cwd, env }), notes);
  assert.deepEqual(appReleaseNotes({ cwd: f.cwd, env }), notes);
  const { history, ...legacy } = notes;
  writeFileSync(notesFile, JSON.stringify(legacy));
  assert.deepEqual(loadBuildReleaseNotes({ cwd: f.cwd, env }), notes);
  for (const changed of [{ version: "2.0.1" }, { tag: "v2.0.1" }, { commit: "0".repeat(40) }, { markdown: "" }, { history: [{}] }, { history: null }]) {
    writeFileSync(notesFile, JSON.stringify({ ...notes, ...changed }));
    assert.throws(() => loadBuildReleaseNotes({ cwd: f.cwd, env }), /不一致/);
  }
});

test("手动 CI 运行明确使用指定 tag，不依赖事件默认分支或任意多 tag", (t) => {
  const f = fixture(t);
  f.git("tag", "v3.0.0-beta.1");
  f.git("tag", "v3.0.0");
  const env = { FSTODO_RELEASE_TAG: "v3.0.0", GITHUB_REF_TYPE: "branch", GITHUB_REF_NAME: "main" };
  assert.equal(resolveVersion({ cwd: f.cwd, release: true, env }), "3.0.0");
  assert.equal(resolveVersion({ cwd: f.cwd, env }), "3.0.0");
  assert.equal(loadBuildReleaseNotes({ cwd: f.cwd, env }).tag, "v3.0.0");
  assert.equal(appReleaseNotes({ cwd: f.cwd, env }).tag, "v3.0.0");
  assert.throws(() => loadBuildReleaseNotes({ cwd: f.cwd, env: { FSTODO_RELEASE_TAG: "main" } }), /构建 tag/);
  assert.throws(() => resolveVersion({ cwd: f.cwd, env: { FSTODO_RELEASE_TAG: "main" } }), /构建 tag/);
});

test("无 tag 的开发界面提供离线提示，不伪造发布记录", (t) => {
  const f = fixture(t);
  f.git("tag", "v1.0.0");
  f.commit("feat: 尚未发布的新功能");
  const notes = appReleaseNotes({ cwd: f.cwd, env: {} });
  assert.equal(notes.tag, null);
  assert.match(notes.version, /^0\.0\.0-dev\.g/);
  assert.match(notes.markdown, /开发版本/);
  assert.deepEqual(notes.history.map((entry) => entry.version), ["1.0.0"]);
  assert.doesNotMatch(notes.history[0].markdown, /尚未发布的新功能/);
});

test("0.7.0 着重介绍事项安排大功能点，并承接 0.6.7 延后开放的首个排期提交", (t) => {
  const f = fixture(t);
  f.git("tag", "v0.6.7");
  f.commit("feat(事项安排)!: 开放侧栏事项安排入口并完善离开确认弹层隔离");
  const preview = f.notes({ version: "0.7.0" });
  assert.match(preview.markdown, /## 重点功能：事项安排\n\n全新开放「事项安排」排期规划工作台/);
  assert.match(preview.markdown, /从已启用的待办与参与来源读取事项及节点排期/);
  assert.match(preview.markdown, /三栏排期工作台/);
  assert.match(preview.markdown, /我的排期与按人查看/);
  assert.match(preview.markdown, /多节点同排与快捷改期/);
  assert.match(preview.markdown, /云端差异核对与安全同步/);

  const repoNotes = generateReleaseNotes({ version: "0.7.0" });
  assert.equal(repoNotes.previousTag, "v0.6.7");
  assert.match(repoNotes.markdown, /## 重点功能：事项安排/);
  assert.match(repoNotes.markdown, /## 新增功能\n\n- 从个人待办读取并规划节点排期/);
  const v067 = repoNotes.history.find((entry) => entry.version === "0.6.7");
  assert.ok(v067);
  assert.doesNotMatch(v067.markdown, /从个人待办读取并规划节点排期/);
});
