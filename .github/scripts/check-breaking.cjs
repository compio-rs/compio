const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

const COMMENT_MARKER = "<!-- cargo-semver-checks: breaking-change -->";
const LABEL = "breaking change";
const MAX_REPORT_LENGTH = 50_000;

function stableFeatureNames(features) {
  const unstable = new Set();
  const visit = (name) => {
    if (unstable.has(name) || !Object.hasOwn(features, name)) {
      return;
    }
    unstable.add(name);
    for (const member of features[name]) {
      visit(member);
    }
  };
  visit("nightly");

  let changed;
  do {
    changed = false;
    for (const [name, members] of Object.entries(features)) {
      if (
        !unstable.has(name) &&
        members.some((member) => unstable.has(member))
      ) {
        unstable.add(name);
        changed = true;
      }
    }
  } while (changed);

  return Object.keys(features)
    .filter((name) => !unstable.has(name))
    .sort();
}

async function readWorkspacePackages(exec, manifestPath) {
  const result = await exec.getExecOutput(
    "cargo",
    [
      "metadata",
      "--manifest-path",
      manifestPath,
      "--no-deps",
      "--format-version",
      "1",
    ],
    { silent: true },
  );
  // --no-deps returns only workspace members. Cargo encodes publish = false as [].
  return JSON.parse(result.stdout).packages.filter(
    ({ publish }) => publish?.length !== 0,
  );
}

async function checkPackage({ baselineDir, core, exec, name, features }) {
  core.startGroup(`Checking ${name}`);
  const args = [
    "semver-checks",
    "check-release",
    "--package",
    name,
    "--baseline-root",
    baselineDir,
    "--release-type",
    "minor",
    "--only-explicit-features",
  ];
  const stableFeatures = stableFeatureNames(features);
  if (stableFeatures.length > 0) {
    args.push("--features", stableFeatures.join(","));
  }

  let result;
  try {
    result = await exec.getExecOutput("cargo", args, {
      ignoreReturnCode: true,
    });
  } finally {
    core.endGroup();
  }

  if (result.exitCode === 0) {
    return null;
  }
  if (result.exitCode === 100) {
    const output = [result.stdout, result.stderr]
      .map((value) => value.trim())
      .filter(Boolean)
      .join("\n");
    return [
      `$ cargo ${args.join(" ")}`,
      output || "cargo-semver-checks reported a breaking public API change.",
    ].join("\n");
  }
  throw new Error(
    `cargo-semver-checks could not check ${name} (exit code ${result.exitCode}).`,
  );
}

async function check({
  baselineRev = process.env.BASELINE_REV,
  core,
  cwd = process.cwd(),
  exec,
  reportPath = process.env.BREAKING_REPORT_PATH,
}) {
  if (!baselineRev) {
    throw new Error("BASELINE_REV is required.");
  }

  const tempDir = fs.mkdtempSync(path.join(os.tmpdir(), "compio-semver-"));
  const baselineDir = path.join(tempDir, "baseline");
  let worktreeAdded = false;

  try {
    await exec.exec("git", ["worktree", "add", "--detach", baselineDir, baselineRev]);
    worktreeAdded = true;

    const currentPackages = await readWorkspacePackages(
      exec,
      path.join(cwd, "Cargo.toml"),
    );
    const baselinePackages = await readWorkspacePackages(
      exec,
      path.join(baselineDir, "Cargo.toml"),
    );
    const baselineNames = new Set(baselinePackages.map(({ name }) => name));
    const reports = new Map();

    for (const { name, features } of currentPackages) {
      // A new crate has no baseline for cargo-semver-checks to compare.
      if (!baselineNames.has(name)) {
        continue;
      }
      const packageReport = await checkPackage({
        baselineDir,
        core,
        exec,
        name,
        features,
      });
      if (packageReport !== null) {
        reports.set(name, packageReport);
      }
    }

    const breaking = [...reports.keys()].sort();
    const report = breaking
      .map((name) => `[${name}]\n${reports.get(name)}`)
      .join("\n\n");
    core.setOutput("breaking", breaking.length > 0);
    core.setOutput("crates", breaking.join("\n"));
    if (reportPath) {
      fs.mkdirSync(path.dirname(reportPath), { recursive: true });
      fs.writeFileSync(
        reportPath,
        `${JSON.stringify({ crates: breaking, report })}\n`,
      );
    }
    return breaking;
  } finally {
    if (worktreeAdded) {
      await exec.exec("git", ["worktree", "remove", "--force", baselineDir], {
        ignoreReturnCode: true,
        silent: true,
      });
    }
    fs.rmSync(tempDir, { force: true, recursive: true });
  }
}

function escapeHtml(value) {
  return value
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;");
}

function formatDiagnostics(diagnostics) {
  const escaped = escapeHtml(diagnostics.trim());
  const suffix = "\n\n... report truncated to fit the GitHub comment limit.";
  return escaped.length <= MAX_REPORT_LENGTH
    ? escaped
    : `${escaped.slice(0, MAX_REPORT_LENGTH - suffix.length)}${suffix}`;
}

function buildReportBody({ crates, diagnostics }) {
  const crateList = crates.map((name) => `- \`${name}\``).join("\n");
  return `${COMMENT_MARKER}
### Breaking API change detected

\`cargo-semver-checks\` found breaking public API changes in these crates:

${crateList}

Add \`!\` before the colon in the PR title, for example \`feat!: ...\` or \`feat(runtime)!: ...\`. In the PR description, explain the affected API, the impact on users, and the migration path.

<details>
<summary>cargo-semver-checks report</summary>

<pre><code>${formatDiagnostics(diagnostics)}</code></pre>
</details>`;
}

function readReport(reportPath) {
  return JSON.parse(fs.readFileSync(reportPath, "utf8"));
}

async function findPullRequest(github, context) {
  const run = context.payload.workflow_run;
  if (!run.head_repository || !run.head_branch) {
    return null;
  }

  // Fork runs can have no PR association. Never take the target from the artifact.
  const pulls = await github.paginate(github.rest.pulls.list, {
    ...context.repo,
    state: "all",
    head: `${run.head_repository.owner.login}:${run.head_branch}`,
    per_page: 100,
  });
  const matches = pulls.filter((pr) => {
    const { head } = pr;
    if (
      head.repo?.id !== run.head_repository.id ||
      head.ref !== run.head_branch ||
      head.sha !== run.head_sha
    ) {
      return false;
    }
    if (run.pull_requests?.length) {
      return run.pull_requests.some(({ number }) => number === pr.number);
    }

    // A PR closed during the check can share its head with a different base.
    return (
      pr.created_at <= run.created_at &&
      (!pr.closed_at || pr.closed_at >= run.created_at)
    );
  });
  return matches.length === 1 && matches[0].state === "open"
    ? matches[0].number
    : null;
}

async function report({ crates, diagnostics, github, context, issueNumber }) {
  const body = buildReportBody({ crates, diagnostics });

  await github.rest.issues.addLabels({
    ...context.repo,
    issue_number: issueNumber,
    labels: [LABEL],
  });

  const comments = await github.paginate(github.rest.issues.listComments, {
    ...context.repo,
    issue_number: issueNumber,
    per_page: 100,
  });
  const existing = comments.find(
    (comment) =>
      comment.user?.type === "Bot" && comment.body?.includes(COMMENT_MARKER),
  );

  if (existing) {
    await github.rest.issues.updateComment({
      ...context.repo,
      comment_id: existing.id,
      body,
    });
  } else {
    await github.rest.issues.createComment({
      ...context.repo,
      issue_number: issueNumber,
      body,
    });
  }
}

async function reportFromFile({ core, reportPath, github, context }) {
  const { crates, report: diagnostics } = readReport(reportPath);
  if (
    !Array.isArray(crates) ||
    !crates.every(
      (name) => typeof name === "string" && /^[\p{XID_Continue}-]+$/u.test(name),
    )
  ) {
    throw new Error("The breaking change report has an invalid crate list.");
  }
  if (crates.length === 0) {
    core.info("No breaking public API changes detected.");
    return false;
  }
  if (typeof diagnostics !== "string" || !diagnostics.trim()) {
    throw new Error("The breaking change report has no diagnostics.");
  }

  const issueNumber = await findPullRequest(github, context);
  if (!issueNumber) {
    core.info("No unique open PR matches the checked head; skipping report.");
    return false;
  }

  await report({ crates, diagnostics, github, context, issueNumber });
  return true;
}

module.exports = {
  buildReportBody,
  check,
  readReport,
  reportFromFile,
  stableFeatureNames,
};
