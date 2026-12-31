"""Exercise the release importer against the original, immutable Speech inventory.

Pass the public audit JSON as a positional argument. No code from any model
or archive is run. Each run uses a fresh directory and the actual importer.
"""
import argparse
import collections
import concurrent.futures
import hashlib
import json
import pathlib
import shutil
import subprocess
import tempfile

ROOT = pathlib.Path(__file__).resolve().parents[1]
SOURCES = ROOT / "distribution/components-src"
SCRIPT = ROOT / "scripts/component-sources.ps1"
LEDGER = "engine-upgrades.json"
BASE = "6ffead3a7b96051beff287ae4c99c7453338cc8253b24041445027b9e3bfab15"


def read(path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


def require(value, detail):
    if not value:
        raise AssertionError(detail)


def change(sources, case):
    path = sources / LEDGER
    ledger = read(path)
    old = ledger["moves"]
    cpu = next(x for x in old if x["platform"] == "windows" and
               x["backend"] == "cpu" and x["unit_id"].startswith("timoncool-") and x["action"] == "relocate")
    if case == "blank":
        ledger = {}
    elif case == "null":
        ledger = None
    elif case == "digest":
        ledger["inventory_sha256"] = "f" * 64
    elif case == "missing":
        old.pop()
    elif case == "hash":
        cpu["from_sha256"] = "f" * 64
    elif case == "backend":
        next(x for x in old if x["backend"] == "cuda12")["backend"] = "cuda13"
    elif case == "wrong_server":
        cpu["unit_id"] = "ggml-llama-cpu"
        cpu["release_id"] = "b13815"
    elif case == "duplicate":
        old[-1] = old[0]
    elif case == "retire_extra":
        cpu["action"] = "retire-asr"
    elif case == "wrong_release":
        cpu["release_id"] = "server-other"
    elif case == "silent_withdrawal":
        ledger["withdrawals"].pop()
    elif case == "changed_reason":
        ledger["withdrawals"][0]["reason_sha256"] = "0" * 64
    elif case == "deny_active":
        ledger["withdrawals"].append(dict(unit_id=cpu["unit_id"], release_id=cpu["release_id"],
                                           reason_sha256="a" * 64))
    elif case in {"missing_weights", "wrong_abi", "wrong_slot"}:
        path = sources / "audio.json"
        ledger = read(path)
        if case == "missing_weights":
            for key in ("files", "proofs", "bindings"):
                ledger[key] = [row for row in ledger[key] if row["file_id"] != "parakeet-ultra-weights"]
            ledger["units"] = [row for row in ledger["units"] if row["unit_id"] != "parakeet-ultra"]
        else:
            unit = next(row for row in ledger["units"] if row["unit_id"] == cpu["unit_id"])
            release = next(row for row in unit["releases"] if row["release_id"] == cpu["release_id"])
            if case == "wrong_abi":
                release["abi"] = "v99"
            else:
                build = next(row for row in release["builds"] if row["os"] == "windows")
                key = build["roles"][0]["file_id"]
                for table in ("files", "proofs"):
                    file = next(row for row in ledger[table] if row["file_id"] == key)
                    for prop in ("marker", "path"):
                        if prop in file:
                            file[prop] = file[prop].replace("/audiocpp-cpu/", "/audiocpp-vulkan/")
    else:
        raise ValueError(case)
    path.write_text(json.dumps(ledger), encoding="utf-8")


def inspect_result(directory):
    report = read(directory / "coverage.json")
    pkg = read(directory / "components.draft.json")
    ledger = read(SOURCES / LEDGER)
    require(report["provenance"]["sources"][LEDGER] ==
            hashlib.sha256((SOURCES / LEDGER).read_bytes()).hexdigest(), "ledger digest not covered")
    counts = collections.Counter(row["status"] for row in report["bindings"])
    require(counts == {"confirmed": 244, "relocated": 18, "retired": 7}, counts)
    require(not report["issues"] and not report["blocked"], "incomplete release")
    files = {f["file_id"]: f for f in pkg["packages"]["files"]}
    releases = {(u["unit_id"], r["release_id"]): r
                for u in pkg["packages"]["units"] for r in u["releases"]}
    for entry in ledger["withdrawals"]:
        release = releases[entry["unit_id"], entry["release_id"]]
        require(release["withdrawn"] and not release["builds"], "withdrawn release was reactivated")
    for row in report["bindings"]:
        if "migration" not in row:
            continue
        move = row["migration"]
        file = files[move["file_id"]]
        require(file["sha256"] == move["artifact_sha256"] and file["marker"] == move["marker"], move)
        platform, rest = row["key"].split(":", 1)
        identity, path = rest.split("/", 1)
        require(identity not in pkg["components"] and f"{identity}@{platform}" not in pkg["components"],
                "legacy schema override for a relocated engine")
        require(all(path not in item["files"] for item in pkg["components"].values()), path)
        release = releases[move["unit_id"], move["release_id"]]
        require(not release["withdrawn"] and any(
            b["os"] == platform and b["variant"] == move["variant"]
            and b["roles"] == [{"role": "server", "file_id": move["file_id"]}]
            for b in release["builds"]), row)


def check(inventory, case, expected):
    with tempfile.TemporaryDirectory(prefix="speech-upgrades-") as tmp:
        target = pathlib.Path(tmp) / "draft"
        sources = SOURCES
        if case:
            sources = pathlib.Path(tmp) / "input"
            shutil.copytree(SOURCES, sources)
            change(sources, case)
        cmd = [shutil.which("pwsh") or "powershell", "-NoProfile", "-NonInteractive", "-File", str(SCRIPT),
               "-InventoryPath", str(inventory), "-InventorySha256", BASE, "-OutputDirectory", str(target),
               "-SourcesDirectory", str(sources), "-Revision", "7", "-UpdatedAt", "2026-12-31", "-Strict"]
        run = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=300)
        output = run.stdout.decode("utf-8", errors="replace")
        if case:
            require(run.returncode and any(error in output for error in expected.split("|")), (case, output[-600:]))
            require(not (target / "components.draft.json").exists(), "failed migration emitted a draft")
        else:
            require(not run.returncode, output[-600:])
            inspect_result(target)
    return case or "complete_inventory"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("inventory", type=pathlib.Path)
    args = parser.parse_args()
    inventory = args.inventory.resolve(strict=True)
    require(hashlib.sha256(inventory.read_bytes()).hexdigest() == BASE, "not the reviewed inventory")
    print(check(inventory, None, None), "OK", flush=True)
    mutations = {
        "blank": "missing_field", "null": "expected_object", "digest": "upgrade_inventory_mismatch",
        "missing": "incomplete_upgrade_ledger", "hash": "unknown_upgrade_source",
        "backend": "upgrade_source_conflict", "wrong_server": "invalid_upgrade_release",
        "wrong_abi": "invalid_upgrade_release", "wrong_slot": "invalid_upgrade_release|invalid_upgrade_file",
        "duplicate": "upgrade_source_conflict", "retire_extra": "unexpected_retirement",
        "wrong_release": "invalid_upgrade_release", "silent_withdrawal": "strict_blockers",
        "changed_reason": "unsafe_withdrawal", "deny_active": "unsafe_withdrawal",
        "missing_weights": "missing_asr_weights",
    }
    with concurrent.futures.ThreadPoolExecutor() as pool:
        results = [pool.submit(check, inventory, *item) for item in mutations.items()]
        for result in concurrent.futures.as_completed(results):
            print(result.result(), "rejected", flush=True)
