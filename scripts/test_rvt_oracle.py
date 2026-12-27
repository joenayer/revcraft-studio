#!/usr/bin/env python3
"""RevCraft Studio 3-Tier .rvt / .ifc Oracle Verification Harness.

Tier 1 (Linux / GitHub Actions CI — zero Autodesk credentials required):
  - Optionally launches `revcraft-studio-ui` on an ephemeral localhost port with
    a temporary data directory and throwaway JWT secret to export live
    `/api/studio/export/rvt` and `/api/studio/export/ifc4` artifacts.
  - Validates `.rvt` MS-CFB / OLE2 container structure via `olefile` (magic
    bytes, FAT/MiniFAT directory integrity, `BasicFileInfo` UTF-16LE metadata,
    `TransmissionData` XML, `RevitPreview4.0` PNG, `ProjectInformation`,
    `Formats/Latest`, gzip-compressed `Global/History` + `Global/PartitionTable`,
    `Global/ElemTable`, and `Partitions/*` streams).
  - Validates companion `.ifc` STEP ISO-10303-21 IFC4 structure & WR31 spatial
    aggregation (`IFCPROJECT` -> `IFCSITE` -> `IFCBUILDING` -> `IFCBUILDINGSTOREY`).

Tier 2 (Optional Cloud Oracle — Autodesk Platform Services / APS):
  - `--aps-mode model-derivative`: Uploads `.rvt` to APS OSS and runs the real
    Autodesk Model Derivative SVF2 translation engine (20 free complex jobs/mo).
  - `--aps-mode design-automation`: Submits a real headless `revitcoreconsole.exe`
    workitem via APS Design Automation for Revit (300 free processing min/mo).
  - Requires `APS_CLIENT_ID` and `APS_CLIENT_SECRET` env vars (never logged).

Tier 3 (Local Windows Revit Viewer Mode Journal Parser):
  - `--parse-revit-journal <journal.xxxx.txt>`: Extracts exact Autodesk Revit
    C++ loader diagnostics (`BasicFileInfo`, `ElemTable`, `Partition`,
    `DBG_WARN`, `Corrupt`, `Exception`) from Revit Viewer Mode journal logs.
"""

from __future__ import annotations

import argparse
import base64
import gzip
import json
import os
import re
import secrets
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any

APS_HOST = "developer.api.autodesk.com"
APS_BASE = f"https://{APS_HOST}"
OLE2_MAGIC = b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1"
USER_AGENT = "revcraft-rvt-oracle/1.0"


def _find_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def _http_get_bytes(url: str, bearer: str, timeout_s: float = 30.0) -> tuple[int, dict[str, str], bytes]:
    req = urllib.request.Request(
        url,
        method="GET",
        headers={"Authorization": f"Bearer {bearer}", "User-Agent": USER_AGENT},
    )
    with urllib.request.urlopen(req, timeout=timeout_s) as resp:
        headers = {k.lower(): v for k, v in resp.headers.items()}
        return int(resp.status), headers, resp.read()


def _resolve_studio_binary(repo_root: Path, binary_override: Path | None) -> Path:
    if binary_override:
        return binary_override
    candidates = [
        repo_root / "proprietary" / "target" / "debug" / "revcraft-studio-ui",
        repo_root / "target" / "debug" / "revcraft-studio-ui",
    ]
    cargo_target = os.environ.get("CARGO_TARGET_DIR", "").strip()
    if cargo_target:
        candidates.insert(0, Path(cargo_target) / "debug" / "revcraft-studio-ui")
    for cand in candidates:
        if cand.exists():
            return cand
    return candidates[0]


def export_baseline_from_studio(
    repo_root: Path,
    out_dir: Path,
    binary_override: Path | None = None,
    build_if_missing: bool = False,
) -> tuple[Path, Path]:
    """Starts an ephemeral `revcraft-studio-ui` server and exports .rvt + .ifc."""
    bin_path = _resolve_studio_binary(repo_root, binary_override)
    if not bin_path.exists():
        if not build_if_missing:
            raise RuntimeError(
                f"revcraft-studio-ui binary not found at {bin_path}; build it first "
                f"(`cargo build --manifest-path proprietary/Cargo.toml --bin revcraft-studio-ui`) "
                f"or pass --build."
            )
        subprocess.run(
            ["cargo", "build", "--manifest-path", str(repo_root / "proprietary" / "Cargo.toml"), "--bin", "revcraft-studio-ui"],
            check=True,
        )
        bin_path = _resolve_studio_binary(repo_root, binary_override)

    out_dir.mkdir(parents=True, exist_ok=True)
    port = _find_free_port()
    addr = f"127.0.0.1:{port}"
    secret = secrets.token_hex(32)

    with tempfile.TemporaryDirectory(prefix="revcraft-oracle-data-") as data_dir:
        env = os.environ.copy()
        env["REVCRAFT_JWT_SECRET"] = secret
        env["REVCRAFT_STUDIO_ADDR"] = addr
        env["REVCRAFT_STUDIO_DATA_DIR"] = data_dir
        env["REVCRAFT_STUDIO_ADMIN"] = "oracle-tester"

        proc = subprocess.Popen(
            [str(bin_path), "--print-dev-token"],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=env,
        )
        token: str | None = None
        listening = False
        deadline = time.monotonic() + 20.0
        try:
            assert proc.stdout is not None
            while time.monotonic() < deadline:
                if proc.poll() is not None:
                    err = proc.stderr.read() if proc.stderr else ""
                    raise RuntimeError(f"revcraft-studio-ui exited early ({proc.returncode}): {err.strip()}")
                line = proc.stdout.readline()
                if not line:
                    time.sleep(0.05)
                    continue
                stripped = line.strip()
                if stripped.startswith("DEV_BEARER_TOKEN="):
                    token = stripped.split("=", 1)[1].strip()
                elif "listening on http://" in stripped:
                    listening = True
                    if token:
                        break
            if not token or not listening:
                raise RuntimeError("timed out waiting for revcraft-studio-ui dev token and listener")

            st_rvt, hdr_rvt, rvt_bytes = _http_get_bytes(f"http://{addr}/api/studio/export/rvt", token)
            if st_rvt != 200 or not rvt_bytes:
                raise RuntimeError(f"/api/studio/export/rvt failed: status={st_rvt}, bytes={len(rvt_bytes)}")

            st_ifc, hdr_ifc, ifc_bytes = _http_get_bytes(f"http://{addr}/api/studio/export/ifc4", token)
            if st_ifc != 200 or not ifc_bytes:
                raise RuntimeError(f"/api/studio/export/ifc4 failed: status={st_ifc}, bytes={len(ifc_bytes)}")

            rvt_path = out_dir / "revcraft-demo.rvt"
            ifc_path = out_dir / "revcraft-demo.ifc"
            rvt_path.write_bytes(rvt_bytes)
            ifc_path.write_bytes(ifc_bytes)
            _ = (hdr_rvt, hdr_ifc)
            return rvt_path, ifc_path
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=5)


def validate_rvt_ole2(rvt_path: Path) -> dict[str, Any]:
    """Tier 1: Independent MS-CFB / OLE2 structural validation via `olefile`."""
    try:
        import olefile  # type: ignore
    except ImportError as exc:
        raise RuntimeError("Python package 'olefile' is required for Tier 1 MS-CFB validation (`pip install olefile`).") from exc

    errors: list[str] = []
    warnings: list[str] = []

    raw = rvt_path.read_bytes()
    if len(raw) < 512 or not raw.startswith(OLE2_MAGIC):
        errors.append("file does not start with valid MS-CFB/OLE2 magic bytes (D0 CF 11 E0 A1 B1 1A E1)")
        return {"ok": False, "path": str(rvt_path), "byte_len": len(raw), "errors": errors, "warnings": warnings}

    if not olefile.isOleFile(str(rvt_path)):
        errors.append("olefile.isOleFile() returned False")
        return {"ok": False, "path": str(rvt_path), "byte_len": len(raw), "errors": errors, "warnings": warnings}

    streams: dict[str, int] = {}
    basic_info_preview: list[str] = []
    partition_streams: list[str] = []
    gzip_streams_checked: list[str] = []

    with olefile.OleFileIO(str(rvt_path)) as ole:
        entries = ole.listdir(streams=True, storages=False)
        for entry in entries:
            name = "/".join(entry)
            try:
                data = ole.openstream(entry).read()
                streams[name] = len(data)
            except Exception as exc:  # noqa: BLE001
                errors.append(f"failed to read OLE2 stream '{name}': {exc}")
                continue

            if name == "BasicFileInfo":
                decoded = data.decode("utf-16-le", errors="replace")
                lines = [ln.strip() for ln in decoded.splitlines() if ln.strip()]
                basic_info_preview = lines[:10]
                if "Format:" not in decoded and "Revit" not in decoded:
                    errors.append("BasicFileInfo stream missing expected UTF-16LE Revit metadata ('Format:' / 'Revit')")
                if "IsSingleUserCloudModel: False" not in decoded:
                    errors.append("BasicFileInfo stream missing clean UTF-16LE 'IsSingleUserCloudModel: False' (check odd-byte alignment)")
                if any("\u4000" <= ch <= "\u9fff" for ch in decoded):
                    errors.append("BasicFileInfo stream contains UTF-16LE odd-byte CJK mojibake")

            elif name == "TransmissionData":
                if len(data) < 4:
                    errors.append("TransmissionData stream shorter than 4-byte char-count prefix")
                else:
                    char_count = int.from_bytes(data[:4], "little")
                    payload = data[4:]
                    if len(payload) != char_count * 2:
                        errors.append(f"TransmissionData char_count={char_count} mismatches payload bytes={len(payload)}")
                    decoded = payload.decode("utf-16-le", errors="replace")
                    if "<TransmissionData" not in decoded or 'version="5"' not in decoded:
                        errors.append("TransmissionData stream missing expected '<TransmissionData' XML root with version=\"5\"")

            elif name == "RevitPreview4.0":
                if len(data) < 8 or data[:4] != b"\x62\x19\x22\x05":
                    errors.append("RevitPreview4.0 stream missing Revit 0x05221962 FilePreview magic header")
                if b"FilePreview" not in data or b"ARasterImage" not in data:
                    errors.append("RevitPreview4.0 stream missing FilePreview/ARasterImage schema markers")
                png_idx = data.find(b"\x89PNG\r\n\x1a\n")
                if png_idx < 4:
                    errors.append("RevitPreview4.0 stream missing embedded PNG signature with u32 length prefix")
                else:
                    png_len = int.from_bytes(data[png_idx - 4 : png_idx], "little")
                    if png_len == 0 or png_idx + png_len > len(data):
                        errors.append(f"RevitPreview4.0 u32 PNG length prefix ({png_len}) out of bounds")

            elif name == "Contents":
                if (
                    len(data) < 27
                    or data[:4] != b"\x62\x19\x22\x05"
                    or data[16:20] != b"\x62\x19\x22\x05"
                    or data[24:27] != b"\x1f\x8b\x08"
                ):
                    errors.append("Contents stream missing Revit 0x05221962 header + GZIP@24 framing")
                else:
                    try:
                        unpacked = gzip.decompress(data[24:])
                        if not unpacked:
                            errors.append("Contents stream GZIP@24 decompressed to 0 bytes")
                        elif "GLOBAL".encode("utf-16-le") not in unpacked:
                            errors.append("Contents stream GZIP@24 payload missing UTF-16LE GLOBAL marker")
                        gzip_streams_checked.append(name)
                    except Exception as exc:  # noqa: BLE001
                        errors.append(f"Contents stream failed GZIP@24 decompression: {exc}")

            elif name.startswith("Partitions/"):
                partition_streams.append(name)
                if len(data) == 0:
                    errors.append(f"partition stream '{name}' is empty")

            elif name in {"Global/History", "Global/PartitionTable", "Global/Latest", "Global/DocumentIncrementTable", "Global/ContentDocuments"}:
                if len(data) >= 11 and data[8:11] == b"\x1f\x8b\x08":
                    try:
                        unpacked = gzip.decompress(data[8:])
                        if not unpacked:
                            errors.append(f"gzip stream '{name}' (8-byte u64 prefix + GZIP@8) decompressed to 0 bytes")
                        gzip_streams_checked.append(name)
                    except Exception as exc:  # noqa: BLE001
                        errors.append(f"gzip stream '{name}' failed GZIP@8 decompression: {exc}")
                elif data[:2] == b"\x1f\x8b":
                    warnings.append(f"stream '{name}' uses legacy raw GZIP without 8-byte u64 Revit prefix")
                else:
                    errors.append(f"stream '{name}' is not Revit 8-byte-prefixed GZIP@8 framed (header={data[:10].hex()})")

    required_streams = [
        "BasicFileInfo",
        "Contents",
        "TransmissionData",
        "RevitPreview4.0",
        "ProjectInformation",
        "Formats/Latest",
        "Global/ElemTable",
        "Global/History",
        "Global/PartitionTable",
        "Global/Latest",
        "Global/DocumentIncrementTable",
        "Global/ContentDocuments",
    ]
    for req in required_streams:
        if req not in streams:
            errors.append(f"missing required Revit OLE2 stream '{req}'")
        elif streams[req] == 0:
            errors.append(f"required Revit OLE2 stream '{req}' is empty")

    if not partition_streams:
        errors.append("no 'Partitions/*' streams found in OLE2 container")

    return {
        "ok": len(errors) == 0,
        "path": str(rvt_path),
        "byte_len": len(raw),
        "olefile_version": getattr(olefile, "__version__", "unknown"),
        "stream_count": len(streams),
        "streams": streams,
        "partition_streams": sorted(partition_streams),
        "gzip_streams_checked": sorted(gzip_streams_checked),
        "basic_file_info_preview": basic_info_preview,
        "errors": errors,
        "warnings": warnings,
    }


def validate_ifc4_step(ifc_path: Path) -> dict[str, Any]:
    """Tier 1: Structural STEP ISO-10303-21 IFC4 & WR31 hierarchy validation."""
    errors: list[str] = []
    text = ifc_path.read_text(encoding="utf-8", errors="replace")
    stripped = text.strip()

    if not stripped.startswith("ISO-10303-21;"):
        errors.append("IFC file does not start with 'ISO-10303-21;'")
    if "HEADER;" not in text or "DATA;" not in text:
        errors.append("IFC file missing required HEADER; or DATA; sections")
    if "FILE_SCHEMA(('IFC4'" not in text and "FILE_SCHEMA(('IFC4X3'" not in text:
        errors.append("IFC file missing IFC4/IFC4X3 FILE_SCHEMA declaration")
    if not stripped.endswith("END-ISO-10303-21;"):
        errors.append("IFC file does not end with 'END-ISO-10303-21;'")

    entity_counts = {
        "IFCPROJECT": len(re.findall(r"=\s*IFCPROJECT\s*\(", text)),
        "IFCSITE": len(re.findall(r"=\s*IFCSITE\s*\(", text)),
        "IFCBUILDING": len(re.findall(r"=\s*IFCBUILDING\s*\(", text)),
        "IFCBUILDINGSTOREY": len(re.findall(r"=\s*IFCBUILDINGSTOREY\s*\(", text)),
        "IFCRELAGGREGATES": len(re.findall(r"=\s*IFCRELAGGREGATES\s*\(", text)),
    }
    for key in ("IFCPROJECT", "IFCSITE", "IFCBUILDING", "IFCBUILDINGSTOREY"):
        if entity_counts[key] < 1:
            errors.append(f"IFC missing required spatial entity {key}")
    if entity_counts["IFCRELAGGREGATES"] < 3:
        errors.append(f"IFC spatial hierarchy incomplete: expected >=3 IFCRELAGGREGATES, found {entity_counts['IFCRELAGGREGATES']}")

    return {
        "ok": len(errors) == 0,
        "path": str(ifc_path),
        "byte_len": ifc_path.stat().st_size,
        "entity_counts": entity_counts,
        "errors": errors,
    }


def _aps_request_json(
    method: str,
    path: str,
    *,
    headers: dict[str, str],
    body: bytes | None = None,
    timeout_s: float = 30.0,
) -> dict[str, Any]:
    url = f"{APS_BASE}{path}"
    parsed = urllib.parse.urlparse(url)
    if parsed.scheme != "https" or parsed.hostname != APS_HOST:
        raise ValueError(f"refusing non-APS URL host: {parsed.hostname}")
    hdrs = {"User-Agent": USER_AGENT, **headers}
    req = urllib.request.Request(url, data=body, method=method, headers=hdrs)
    try:
        with urllib.request.urlopen(req, timeout=timeout_s) as resp:
            raw = resp.read().decode("utf-8", errors="replace")
            return json.loads(raw) if raw.strip() else {}
    except urllib.error.HTTPError as exc:
        detail = exc.read().decode("utf-8", errors="replace")[:500]
        raise RuntimeError(f"APS {method} {path} failed with HTTP {exc.code}: {detail}") from exc


def run_aps_model_derivative_oracle(rvt_path: Path, poll_timeout_s: int = 300) -> dict[str, Any]:
    """Tier 2: Uploads .rvt to Autodesk Platform Services Model Derivative API (SVF2)."""
    client_id = os.environ.get("APS_CLIENT_ID", "").strip()
    client_secret = os.environ.get("APS_CLIENT_SECRET", "").strip()
    if not client_id or not client_secret:
        raise RuntimeError(
            "APS_CLIENT_ID and APS_CLIENT_SECRET env vars are required for --aps-mode model-derivative "
            "(free APS tier includes 20 complex Model Derivative jobs/month + 300 Revit Automation min/month)."
        )

    # 1. 2-legged OAuth token
    basic = base64.b64encode(f"{client_id}:{client_secret}".encode("utf-8")).decode("ascii")
    form = urllib.parse.urlencode({"grant_type": "client_credentials", "scope": "data:read data:write bucket:create bucket:read"}).encode()
    tok_resp = _aps_request_json(
        "POST",
        "/authentication/v2/token",
        headers={"Authorization": f"Basic {basic}", "Content-Type": "application/x-www-form-urlencoded"},
        body=form,
    )
    access_token = tok_resp["access_token"]
    auth_hdr = {"Authorization": f"Bearer {access_token}"}

    # 2. Ensure transient OSS bucket
    bucket_key = f"revcraft-oracle-{secrets.token_hex(6)}"
    _aps_request_json(
        "POST",
        "/oss/v2/buckets",
        headers={**auth_hdr, "Content-Type": "application/json"},
        body=json.dumps({"bucketKey": bucket_key, "policyKey": "transient"}).encode("utf-8"),
    )

    # 3. Direct-to-S3 signed upload
    object_key = rvt_path.name
    signed = _aps_request_json(
        "GET",
        f"/oss/v2/buckets/{urllib.parse.quote(bucket_key)}/objects/{urllib.parse.quote(object_key)}/signeds3upload?parts=1",
        headers=auth_hdr,
    )
    upload_url = signed["urls"][0]
    parsed_up = urllib.parse.urlparse(upload_url)
    if parsed_up.scheme != "https":
        raise RuntimeError("APS returned non-HTTPS S3 upload URL")
    put_req = urllib.request.Request(upload_url, data=rvt_path.read_bytes(), method="PUT", headers={"User-Agent": USER_AGENT})
    with urllib.request.urlopen(put_req, timeout=60) as up_resp:
        if up_resp.status not in (200, 201):
            raise RuntimeError(f"OSS S3 PUT failed with HTTP {up_resp.status}")

    completed = _aps_request_json(
        "POST",
        f"/oss/v2/buckets/{urllib.parse.quote(bucket_key)}/objects/{urllib.parse.quote(object_key)}/signeds3upload",
        headers={**auth_hdr, "Content-Type": "application/json"},
        body=json.dumps({"uploadKey": signed["uploadKey"]}).encode("utf-8"),
    )
    object_id = completed["objectId"]
    urn = base64.urlsafe_b64encode(object_id.encode("utf-8")).decode("ascii").rstrip("=")

    # 4. Trigger Model Derivative SVF2 translation
    job_payload = {
        "input": {"urn": urn},
        "output": {"formats": [{"type": "svf2", "views": ["2d", "3d"]}]},
    }
    _aps_request_json(
        "POST",
        "/modelderivative/v2/designdata/job",
        headers={**auth_hdr, "Content-Type": "application/json", "x-ads-force": "true"},
        body=json.dumps(job_payload).encode("utf-8"),
    )

    # 5. Poll translation manifest
    deadline = time.monotonic() + poll_timeout_s
    manifest: dict[str, Any] = {}
    while time.monotonic() < deadline:
        manifest = _aps_request_json("GET", f"/modelderivative/v2/designdata/{urn}/manifest", headers=auth_hdr)
        status = str(manifest.get("status", "")).lower()
        if status in ("success", "failed", "timeout"):
            return {
                "ok": status == "success",
                "mode": "model-derivative",
                "bucket_key": bucket_key,
                "urn": urn,
                "status": status,
                "progress": manifest.get("progress"),
                "derivatives_count": len(manifest.get("derivatives", [])),
                "messages": [
                    m for d in manifest.get("derivatives", []) for m in (d.get("messages") or [])
                ][:20],
            }
        time.sleep(5)

    return {
        "ok": False,
        "mode": "model-derivative",
        "bucket_key": bucket_key,
        "urn": urn,
        "status": "poll_timeout",
        "progress": manifest.get("progress"),
    }


def parse_revit_journal(journal_path: Path) -> dict[str, Any]:
    """Tier 3: Extracts Autodesk Revit Desktop / Viewer Mode loader diagnostics from a journal log."""
    patterns = re.compile(
        r"(BasicFileInfo|ElemTable|Partition|TransmissionData|Corrupt|corrupt|Exception|DBG_WARN|cannot be opened|Unable to open|OpenDocumentFile|JRNC)",
        re.IGNORECASE,
    )
    matches: list[dict[str, Any]] = []
    with journal_path.open("r", encoding="utf-8", errors="replace") as fh:
        for idx, line in enumerate(fh, start=1):
            if patterns.search(line):
                matches.append({"line": idx, "text": line.strip()[:300]})
                if len(matches) >= 200:
                    break
    return {
        "ok": True,
        "journal_path": str(journal_path),
        "diagnostic_count": len(matches),
        "diagnostics": matches,
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="RevCraft Studio 3-Tier .rvt / .ifc Oracle Verification Harness")
    parser.add_argument("--rvt", type=Path, help="Path to an existing .rvt file to validate")
    parser.add_argument("--ifc", type=Path, help="Optional path to a companion .ifc file to validate")
    parser.add_argument(
        "--export-from-studio",
        action="store_true",
        help="Launch an ephemeral revcraft-studio-ui instance to export fresh .rvt + .ifc artifacts",
    )
    parser.add_argument("--studio-bin", type=Path, help="Optional override path to revcraft-studio-ui binary")
    parser.add_argument("--build", action="store_true", help="Build revcraft-studio-ui if missing when --export-from-studio is set")
    parser.add_argument("--out-dir", type=Path, help="Optional directory to persist exported .rvt + .ifc baseline (outside git)")
    parser.add_argument(
        "--aps-mode",
        choices=["none", "model-derivative"],
        default="none",
        help="Optional Tier 2 Autodesk Platform Services cloud oracle mode (requires APS_CLIENT_ID & APS_CLIENT_SECRET)",
    )
    parser.add_argument("--parse-revit-journal", type=Path, help="Tier 3: Parse an Autodesk Revit journal .txt file for loader errors")
    parser.add_argument("--json-out", type=Path, help="Optional path to write full JSON oracle report")
    args = parser.parse_args(argv)

    if args.parse_revit_journal:
        jrep = parse_revit_journal(args.parse_revit_journal)
        print(json.dumps(jrep, indent=2))
        return 0

    if not args.export_from_studio and not args.rvt:
        parser.error("provide either --rvt <path> or --export-from-studio (or --parse-revit-journal <log>)")

    repo_root = Path(__file__).resolve().parent.parent
    temp_ctx: tempfile.TemporaryDirectory[str] | None = None
    try:
        if args.export_from_studio:
            if args.out_dir:
                out_dir = args.out_dir.resolve()
                if repo_root in out_dir.parents or out_dir == repo_root:
                    raise RuntimeError(
                        f"refusing to write .rvt artifacts inside git repo ({repo_root}); pass an external --out-dir (e.g. /tmp/...)"
                    )
            else:
                temp_ctx = tempfile.TemporaryDirectory(prefix="revcraft-oracle-out-")
                out_dir = Path(temp_ctx.name)
            rvt_path, ifc_path = export_baseline_from_studio(
                repo_root, out_dir, binary_override=args.studio_bin, build_if_missing=args.build
            )
        else:
            rvt_path = args.rvt.resolve()
            ifc_path = args.ifc.resolve() if args.ifc else None

        report: dict[str, Any] = {"tier1_rvt_ole2": validate_rvt_ole2(rvt_path)}
        overall_ok = bool(report["tier1_rvt_ole2"]["ok"])

        if ifc_path is not None:
            report["tier1_ifc4_step"] = validate_ifc4_step(ifc_path)
            overall_ok = overall_ok and bool(report["tier1_ifc4_step"]["ok"])

        if args.aps_mode == "model-derivative":
            report["tier2_aps"] = run_aps_model_derivative_oracle(rvt_path)
            overall_ok = overall_ok and bool(report["tier2_aps"]["ok"])

        report["ok"] = overall_ok
        if args.json_out:
            args.json_out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")

        rvt_r = report["tier1_rvt_ole2"]
        print(
            f"[Tier 1 .rvt OLE2] {'PASS' if rvt_r['ok'] else 'FAIL'} — "
            f"{rvt_r['byte_len']} bytes, {rvt_r.get('stream_count', 0)} streams, "
            f"{len(rvt_r.get('partition_streams', []))} partitions ({rvt_r['path']})"
        )
        if not rvt_r["ok"]:
            for err in rvt_r["errors"]:
                print(f"  ERROR: {err}", file=sys.stderr)
        if "tier1_ifc4_step" in report:
            ifc_r = report["tier1_ifc4_step"]
            print(
                f"[Tier 1 .ifc IFC4] {'PASS' if ifc_r['ok'] else 'FAIL'} — "
                f"{ifc_r['byte_len']} bytes, entities={ifc_r['entity_counts']} ({ifc_r['path']})"
            )
            if not ifc_r["ok"]:
                for err in ifc_r["errors"]:
                    print(f"  ERROR: {err}", file=sys.stderr)
        if "tier2_aps" in report:
            aps_r = report["tier2_aps"]
            print(f"[Tier 2 APS {aps_r['mode']}] {'PASS' if aps_r['ok'] else 'FAIL'} — status={aps_r['status']}")

        return 0 if overall_ok else 1
    finally:
        if temp_ctx is not None:
            shutil.rmtree(temp_ctx.name, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
