const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

const { check, reportFromFile } = require("./check-breaking.cjs");

function metadata(packages) {
  return {
    packages: packages.map((entry) => ({
      features: {},
      publish: null,
      ...(typeof entry === "string" ? { name: entry } : entry),
    })),
  };
}

function mockCore() {
  return {
    groups: [],
    info() {},
    outputs: {},
    endGroup() {},
    setOutput(name, value) {
      this.outputs[name] = value;
    },
    startGroup(name) {
      this.groups.push(name);
    },
  };
}

function mockExec({
  baseline,
  current,
  outputs = {},
  semverArgs = [],
  statuses = {},
}) {
  let metadataCall = 0;
  return {
    async exec() {
      return 0;
    },
    async getExecOutput(tool, args) {
      assert.equal(tool, "cargo");
      if (args[0] === "metadata") {
        const value = metadataCall++ === 0 ? current : baseline;
        return { exitCode: 0, stderr: "", stdout: JSON.stringify(metadata(value)) };
      }

      semverArgs.push(args);
      const packageName = args[args.indexOf("--package") + 1];
      return {
        exitCode: statuses[packageName] ?? 0,
        stderr: "",
        stdout: outputs[packageName] ?? "",
      };
    },
  };
}

test("reports incompatible crates and ignores deleted crates", async () => {
  const core = mockCore();
  const exec = mockExec({
    baseline: ["compio", "compio-buf", "compio-fs"],
    current: ["compio", "compio-buf", "compio-net"],
    statuses: { "compio-buf": 100 },
    outputs: { "compio-buf": "buffer compatibility report" },
  });
  const tempDir = fs.mkdtempSync(path.join(os.tmpdir(), "compio-semver-test-"));
  const reportPath = path.join(tempDir, "report.json");
  try {
    const breaking = await check({
      baselineRev: "base",
      core,
      exec,
      reportPath,
    });

    assert.deepEqual(breaking, ["compio-buf"]);
    assert.deepEqual(core.outputs, { breaking: true, crates: "compio-buf" });
    const report = JSON.parse(fs.readFileSync(reportPath, "utf8"));
    assert.deepEqual(report.crates, ["compio-buf"]);
    assert.match(report.report, /\[compio-buf\]/);
    assert.match(report.report, /buffer compatibility report/);
    assert.doesNotMatch(report.report, /compio-fs/);
  } finally {
    fs.rmSync(tempDir, { force: true, recursive: true });
  }
});

test("reports a compatible workspace", async () => {
  const core = mockCore();
  const exec = mockExec({
    baseline: ["compio", "compio-driver", "compio-runtime"],
    current: ["compio", "compio-driver"],
  });

  const breaking = await check({ baselineRev: "base", core, exec });

  assert.deepEqual(breaking, []);
  assert.deepEqual(core.outputs, { breaking: false, crates: "" });
});

test("checks all publishable crates common to both workspaces", async () => {
  const core = mockCore();
  const semverArgs = [];
  const packages = [
    "compio",
    "compio-driver",
    "compio-macros",
    { name: "compio-net", publish: ["crates-io"] },
    { name: "internal", publish: [] },
  ];
  const exec = mockExec({
    baseline: [...packages, { name: "old-tool", publish: [] }],
    current: [...packages, "new-crate"],
    semverArgs,
  });

  const breaking = await check({ baselineRev: "base", core, exec });

  assert.deepEqual(breaking, []);
  assert.deepEqual(
    semverArgs.map((args) => args[args.indexOf("--package") + 1]),
    ["compio", "compio-driver", "compio-macros", "compio-net"],
  );
});

test("checks one package with stable features only", async () => {
  const core = mockCore();
  const semverArgs = [];
  const packages = [
    {
      features: {
        all: ["bytes"],
        bytes: ["dep:bytes"],
        default: ["bytes"],
        nightly: ["read_buf"],
        "nightly-all": ["nightly"],
        read_buf: [],
      },
      name: "compio-driver",
    },
  ];
  const exec = mockExec({
    baseline: packages,
    current: packages,
    semverArgs,
  });

  await check({ baselineRev: "base", core, exec });

  const [args] = semverArgs;
  assert.ok(args.includes("--only-explicit-features"));
  assert.equal(args[args.indexOf("--features") + 1], "all,bytes,default");
});

test("fails when cargo-semver-checks cannot complete", async () => {
  const core = mockCore();
  const exec = mockExec({
    baseline: ["compio"],
    current: ["compio"],
    statuses: { compio: 101 },
  });

  await assert.rejects(
    check({ baselineRev: "base", core, exec }),
    /could not check compio \(exit code 101\)/,
  );
});

const forkHead = {
  repo: { id: 7, owner: { login: "contributor" } },
  ref: "fix/buffer",
  sha: "abc123",
};

const forkPr = {
  number: 42,
  head: forkHead,
  state: "open",
  created_at: "2026-12-23T09:00:00Z",
  closed_at: null,
};

async function reportRun({
  head = forkHead,
  associated = [],
  pulls,
  crates = ["compio-runtime", "compio-net"],
}) {
  const calls = [];
  const github = {
    paginate: (method, args) => method(args),
    rest: {
      pulls: {
        list: async (args) => {
          assert.equal(args.head, `${head.repo.owner.login}:${head.ref}`);
          return pulls.filter(
            (pr) => args.state === "all" || args.state === pr.state,
          );
        },
      },
      issues: {
        addLabels: async (args) => calls.push(["addLabels", args]),
        createComment: async (args) => calls.push(["createComment", args]),
        listComments: async () => [],
      },
    },
  };
  const context = {
    repo: { owner: "compio-rs", repo: "compio" },
    payload: {
      workflow_run: {
        created_at: "2026-12-23T10:00:00Z",
        head_repository: head.repo,
        head_branch: head.ref,
        head_sha: head.sha,
        pull_requests: associated,
      },
    },
  };

  const tempDir = fs.mkdtempSync(path.join(os.tmpdir(), "compio-report-test-"));
  const reportPath = path.join(tempDir, "report.json");
  fs.writeFileSync(
    reportPath,
    JSON.stringify({
      crates,
      report:
        "[compio-runtime]\n<breaking> runtime API\n\n[compio-net]\nremoved API",
    }),
  );
  try {
    const reported = await reportFromFile({
      core: mockCore(),
      github,
      context,
      reportPath,
    });
    return { calls, reported };
  } finally {
    fs.rmSync(tempDir, { force: true, recursive: true });
  }
}

test("labels and comments on the matching fork PR without a run association", async () => {
  const { calls, reported } = await reportRun({
    pulls: [forkPr],
  });
  assert.equal(reported, true);
  const label = calls.find(([name]) => name === "addLabels")[1];
  assert.equal(label.issue_number, 42);
  assert.deepEqual(label.labels, ["breaking change"]);
  const comment = calls.find(([name]) => name === "createComment")[1];
  assert.equal(comment.issue_number, 42);
  assert.match(comment.body, /- `compio-runtime`/);
  assert.match(comment.body, /- `compio-net`/);
  assert.match(comment.body, /`feat!: \.\.\.`/);
  assert.match(comment.body, /migration path/);
  assert.match(comment.body, /<details>/);
  assert.match(comment.body, /<summary>cargo-semver-checks report<\/summary>/);
  assert.match(comment.body, /<pre><code>/);
  assert.match(comment.body, /&lt;breaking&gt; runtime API/);
  assert.match(comment.body, /<\/code><\/pre>/);
  assert.doesNotMatch(comment.body, /workflow run|actions\/runs/);
});

test("uses the associated PR when the same head targets multiple bases", async () => {
  const head = { ...forkHead, repo: { id: 1, owner: { login: "compio-rs" } } };
  const { calls, reported } = await reportRun({
    head,
    associated: [{ number: 43 }],
    pulls: [
      { ...forkPr, head },
      { ...forkPr, number: 43, head },
    ],
  });
  assert.equal(reported, true);
  assert.deepEqual(calls.map(([, args]) => args.issue_number), [43, 43]);
});

test("rejects markup in crate names from the fork artifact", async () => {
  await assert.rejects(
    reportRun({
      pulls: [forkPr],
      crates: ["compio`\n@someone"],
    }),
    /invalid crate list/,
  );
});

test("closing one fork PR during the check cannot redirect its report", async () => {
  const closed = {
    ...forkPr,
    state: "closed",
    closed_at: "2026-12-23T10:02:00Z",
  };
  const otherBase = { ...forkPr, number: 43 };
  for (const pulls of [[closed], [closed, otherBase]]) {
    const { calls, reported } = await reportRun({ pulls });
    assert.equal(reported, false);
    assert.deepEqual(calls, []);
  }
});

test("ignores PRs closed before or opened after the fork run began", async () => {
  const { calls, reported } = await reportRun({
    pulls: [
      {
        ...forkPr,
        number: 41,
        state: "closed",
        closed_at: "2026-12-23T09:59:00Z",
      },
      forkPr,
      { ...forkPr, number: 43, created_at: "2026-12-23T10:01:00Z" },
    ],
  });
  assert.equal(reported, true);
  assert.deepEqual(calls.map(([, args]) => args.issue_number), [42, 42]);
});

test("does not write to stale, unrelated, or ambiguous PRs", async () => {
  for (const options of [
    { pulls: [] },
    { head: { ...forkHead, repo: null }, pulls: [forkPr] },
    { pulls: [{ ...forkPr, head: { ...forkHead, repo: { id: 8 } } }] },
    { pulls: [{ ...forkPr, head: { ...forkHead, ref: "other" } }] },
    { pulls: [{ ...forkPr, head: { ...forkHead, sha: "newer" } }] },
    { pulls: [forkPr, { ...forkPr, number: 43 }] },
    { pulls: [forkPr], associated: [{ number: 43 }] },
  ]) {
    const { calls, reported } = await reportRun(options);
    assert.equal(reported, false);
    assert.deepEqual(calls, []);
  }
});
