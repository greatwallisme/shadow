#!/usr/bin/env python3
"""Serve (or write) a review page for a skill's eval runs.

A run is any directory holding an `outputs/` subdirectory, laid out as

    <workspace>/iteration-1/<eval-dir>/<configuration>/run-1/outputs/

The page embeds every output inline — text as text, images as data URIs,
binary as a download link — plus the grading and the benchmark tab, so the
operator can read the results in a browser without any extra tooling.

Feedback saves to `feedback.json` in the workspace: typed into the page when
a server is running, or downloaded by the page's Submit button and copied
into the workspace when it is not (`--static`, which needs no display and no
browser — the right form for a headless or remote box).

Usage:
    python -m eval-viewer.generate_review <workspace> --benchmark <benchmark.json>
    python -m eval-viewer.generate_review <workspace> --static report.html
"""

from __future__ import annotations

import argparse
import base64
import json
import mimetypes
import re
import sys
from functools import partial
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

# Transcript-like files are grading inputs, not outputs worth reviewing.
METADATA_FILES = {"transcript.md", "user_notes.md", "metrics.json"}

TEXT_EXTENSIONS = {
    ".txt", ".md", ".json", ".csv", ".py", ".js", ".ts", ".tsx", ".jsx",
    ".yaml", ".yml", ".xml", ".html", ".css", ".sh", ".rb", ".go", ".rs",
    ".java", ".c", ".cpp", ".h", ".hpp", ".sql", ".r", ".toml",
}
IMAGE_EXTENSIONS = {".png", ".jpg", ".jpeg", ".gif", ".svg", ".webp"}
MIME_OVERRIDES = {
    ".svg": "image/svg+xml",
    ".xlsx": "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ".docx": "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    ".pptx": "application/vnd.openxmlformats-officedocument.presentationml.presentation",
}
SKIP_DIRS = {"node_modules", ".git", "__pycache__", "skill", "inputs"}


def get_mime_type(path: Path) -> str:
    override = MIME_OVERRIDES.get(path.suffix.lower())
    if override:
        return override
    guessed, _ = mimetypes.guess_type(str(path))
    return guessed or "application/octet-stream"


def find_runs(workspace: Path) -> list[dict]:
    """Every directory with an `outputs/` child, as a run record."""
    runs: list[dict] = []
    _find_runs(workspace, workspace, runs)
    runs.sort(key=lambda run: (run.get("eval_id") if run.get("eval_id") is not None else 1 << 30, run["id"]))
    return runs


def _find_runs(root: Path, current: Path, runs: list[dict]) -> None:
    if not current.is_dir():
        return
    if (current / "outputs").is_dir():
        run = build_run(root, current)
        if run:
            runs.append(run)
        return
    for child in sorted(current.iterdir()):
        if child.is_dir() and child.name not in SKIP_DIRS:
            _find_runs(root, child, runs)


def _eval_ancestors(run_dir: Path, stop: Path) -> list[Path]:
    """`run_dir` and its ancestors up to (not past) `stop`, nearest first."""
    ancestors: list[Path] = []
    current = run_dir
    stop = stop.resolve()
    while True:
        ancestors.append(current)
        if current.resolve() == stop or current.parent == current:
            return ancestors
        current = current.parent


def build_run(root: Path, run_dir: Path) -> dict | None:
    prompt = ""
    eval_id = None
    # The metadata sits at the EVAL level, and a run dir is two levels below
    # it (`<eval>/<configuration>/run-N/outputs`). Walking up to the ancestor
    # whose name starts with `eval-` keeps the lookup layout-driven instead of
    # hardcoding a depth — an earlier version checked only `run_dir` and its
    # parent, so every prompt silently rendered as "(no prompt recorded)".
    for ancestor in _eval_ancestors(run_dir, root.parent):
        candidate = ancestor / "eval_metadata.json"
        if not candidate.is_file():
            continue
        try:
            metadata = json.loads(candidate.read_text(encoding="utf-8"))
        except (json.JSONDecodeError, OSError):
            continue
        prompt = metadata.get("prompt", "")
        eval_id = metadata.get("eval_id")
        if prompt or eval_id is not None:
            break

    if not prompt:
        for candidate in (run_dir / "transcript.md", run_dir / "outputs" / "transcript.md"):
            if not candidate.is_file():
                continue
            try:
                text = candidate.read_text(encoding="utf-8", errors="replace")
            except OSError:
                continue
            match = re.search(r"## Eval Prompt\n\n([\s\S]*?)(?=\n##|$)", text)
            if match:
                prompt = match.group(1).strip()
                break
    if not prompt:
        prompt = "(no prompt recorded)"

    outputs_dir = run_dir / "outputs"
    outputs = [
        embed_file(path)
        for path in sorted(outputs_dir.iterdir())
        if path.is_file() and path.name not in METADATA_FILES
    ]

    grading = None
    for candidate in (run_dir / "grading.json", run_dir.parent / "grading.json"):
        if candidate.is_file():
            try:
                grading = json.loads(candidate.read_text(encoding="utf-8"))
            except (json.JSONDecodeError, OSError):
                grading = None
            if grading:
                break

    return {
        "id": str(run_dir.relative_to(root)).replace("/", "-").replace("\\", "-"),
        "prompt": prompt,
        "eval_id": eval_id,
        "outputs": outputs,
        "grading": grading,
    }


def embed_file(path: Path) -> dict:
    """One output file, embedded so the page stays self-contained."""
    extension = path.suffix.lower()
    mime = get_mime_type(path)
    if extension in TEXT_EXTENSIONS:
        try:
            content = path.read_text(encoding="utf-8", errors="replace")
        except OSError:
            content = "(error reading file)"
        return {"name": path.name, "type": "text", "content": content}

    try:
        raw = path.read_bytes()
    except OSError:
        return {"name": path.name, "type": "error", "content": "(error reading file)"}
    encoded = base64.b64encode(raw).decode("ascii")
    data_uri = f"data:{mime};base64,{encoded}"
    if extension in IMAGE_EXTENSIONS:
        return {"name": path.name, "type": "image", "mime": mime, "data_uri": data_uri}
    if extension == ".pdf":
        return {"name": path.name, "type": "pdf", "data_uri": data_uri}
    return {"name": path.name, "type": "binary", "mime": mime, "data_uri": data_uri}


def load_previous_iteration(workspace: Path) -> dict[str, dict]:
    """The previous iteration's feedback and outputs, keyed by run id."""
    previous: dict[str, dict] = {}
    feedback: dict[str, str] = {}
    feedback_path = workspace / "feedback.json"
    if feedback_path.is_file():
        try:
            data = json.loads(feedback_path.read_text(encoding="utf-8"))
            feedback = {
                review["run_id"]: review["feedback"]
                for review in data.get("reviews", [])
                if review.get("feedback", "").strip()
            }
        except (json.JSONDecodeError, OSError, KeyError):
            pass

    for run in find_runs(workspace):
        previous[run["id"]] = {
            "feedback": feedback.get(run["id"], ""),
            "outputs": run.get("outputs", []),
        }
    for run_id, text in feedback.items():
        previous.setdefault(run_id, {"feedback": text, "outputs": []})
    return previous


def generate_html(
    runs: list[dict],
    skill_name: str,
    previous: dict[str, dict] | None = None,
    benchmark: dict | None = None,
) -> str:
    template_path = Path(__file__).resolve().parent / "viewer.html"
    template = template_path.read_text(encoding="utf-8")
    previous_feedback: dict[str, str] = {}
    previous_outputs: dict[str, list[dict]] = {}
    for run_id, data in (previous or {}).items():
        if data.get("feedback"):
            previous_feedback[run_id] = data["feedback"]
        if data.get("outputs"):
            previous_outputs[run_id] = data["outputs"]

    embedded: dict = {
        "skill_name": skill_name,
        "runs": runs,
        "previous_feedback": previous_feedback,
        "previous_outputs": previous_outputs,
    }
    if benchmark:
        embedded["benchmark"] = benchmark
    # `</script>` inside any embedded string would close the page's script
    # block early; escaping the slash keeps the JSON inert and still valid.
    payload = json.dumps(embedded).replace("</", "<\\/")
    return template.replace("/*__EMBEDDED_DATA__*/", f"const EMBEDDED_DATA = {payload};")


class ReviewHandler(BaseHTTPRequestHandler):
    """Serves the page (regenerated per load) and accepts feedback."""

    def __init__(
        self,
        workspace: Path,
        skill_name: str,
        feedback_path: Path,
        previous: dict[str, dict],
        benchmark_path: Path | None,
        *args,
        **kwargs,
    ) -> None:
        self.workspace = workspace
        self.skill_name = skill_name
        self.feedback_path = feedback_path
        self.previous = previous
        self.benchmark_path = benchmark_path
        super().__init__(*args, **kwargs)

    def do_GET(self) -> None:  # noqa: N802 - BaseHTTPRequestHandler contract
        if self.path in ("/", "/index.html"):
            runs = find_runs(self.workspace)
            benchmark = None
            if self.benchmark_path and self.benchmark_path.is_file():
                try:
                    benchmark = json.loads(self.benchmark_path.read_text(encoding="utf-8"))
                except (json.JSONDecodeError, OSError):
                    benchmark = None
            content = generate_html(runs, self.skill_name, self.previous, benchmark).encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(content)))
            self.end_headers()
            self.wfile.write(content)
        elif self.path == "/api/feedback":
            data = b"{}"
            if self.feedback_path.is_file():
                data = self.feedback_path.read_bytes()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
        else:
            self.send_error(404)

    def do_POST(self) -> None:  # noqa: N802 - BaseHTTPRequestHandler contract
        if self.path != "/api/feedback":
            self.send_error(404)
            return
        length = int(self.headers.get("Content-Length", 0))
        body = self.rfile.read(length)
        try:
            data = json.loads(body)
            if not isinstance(data, dict) or "reviews" not in data:
                raise ValueError("expected a JSON object with a `reviews` key")
            self.feedback_path.write_text(
                json.dumps(data, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
            )
            response = b'{"ok":true}'
            status = 200
        except (json.JSONDecodeError, OSError, ValueError) as error:
            response = json.dumps({"error": str(error)}).encode()
            status = 500
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(response)))
        self.end_headers()
        self.wfile.write(response)

    def log_message(self, format: str, *args: object) -> None:  # noqa: A002
        """Silence per-request logging; the operator reads the page, not the terminal."""


def main() -> int:
    parser = argparse.ArgumentParser(description="Serve or write a skill eval review page")
    parser.add_argument("workspace", type=Path)
    parser.add_argument("--port", "-p", type=int, default=3117)
    parser.add_argument("--skill-name", "-n", default=None)
    parser.add_argument("--previous-workspace", type=Path, default=None)
    parser.add_argument("--benchmark", type=Path, default=None)
    parser.add_argument(
        "--static",
        "-s",
        type=Path,
        default=None,
        help="Write a standalone HTML file instead of serving (headless boxes)",
    )
    args = parser.parse_args()

    workspace = args.workspace.resolve()
    if not workspace.is_dir():
        print(f"Error: {workspace} is not a directory", file=sys.stderr)
        return 1
    runs = find_runs(workspace)
    if not runs:
        print(f"No runs found in {workspace}", file=sys.stderr)
        return 1

    skill_name = args.skill_name or workspace.name.replace("-workspace", "")
    feedback_path = workspace / "feedback.json"
    previous = (
        load_previous_iteration(args.previous_workspace.resolve())
        if args.previous_workspace
        else {}
    )
    benchmark_path = args.benchmark.resolve() if args.benchmark else None
    benchmark = None
    if benchmark_path and benchmark_path.is_file():
        try:
            benchmark = json.loads(benchmark_path.read_text(encoding="utf-8"))
        except (json.JSONDecodeError, OSError):
            benchmark = None

    if args.static:
        args.static.parent.mkdir(parents=True, exist_ok=True)
        args.static.write_text(
            generate_html(runs, skill_name, previous, benchmark), encoding="utf-8"
        )
        print(f"Static viewer written to: {args.static}", file=sys.stderr)
        return 0

    handler = partial(
        ReviewHandler, workspace, skill_name, feedback_path, previous, benchmark_path
    )
    try:
        server = HTTPServer(("127.0.0.1", args.port), handler)
    except OSError:
        # The requested port is busy: bind an ephemeral one instead of
        # killing whatever is listening — it may be the operator's.
        server = HTTPServer(("127.0.0.1", 0), handler)
    port = server.server_address[1]

    print(f"\n  Eval viewer: http://localhost:{port}")
    print(f"  Workspace:   {workspace}")
    print(f"  Feedback:    {feedback_path}")
    if previous:
        print(f"  Previous:    {args.previous_workspace} ({len(previous)} runs)")
    if benchmark_path:
        print(f"  Benchmark:   {benchmark_path}")
    print("\n  Press Ctrl+C to stop.\n")

    try:
        server.serve_forever()
    except KeyboardInterrupt:
        print("\nStopped.")
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
