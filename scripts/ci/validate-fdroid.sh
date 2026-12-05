#!/usr/bin/env bash
# Validate an F-Droid metadata YAML recipe (pure Python stdlib + optional PyYAML).
# Usage: scripts/ci/validate-fdroid.sh [path/to/org.konnext.Konnext.yml]
set -euo pipefail

recipe_path="${1:-packaging/fdroid/org.konnext.Konnext.yml}"

if [[ ! -f "$recipe_path" ]]; then
    echo "F-Droid recipe not found: $recipe_path" >&2
    exit 1
fi

python3 - "$recipe_path" <<'PY'
import json
import re
import sys
from pathlib import Path


def strip_comment(line: str) -> str:
    in_single = False
    in_double = False
    escaped = False
    for idx, ch in enumerate(line):
        if escaped:
            escaped = False
            continue
        if in_double and ch == "\\":
            escaped = True
            continue
        if ch == "'" and not in_double:
            in_single = not in_single
        elif ch == '"' and not in_single:
            in_double = not in_double
        elif ch == "#" and not in_single and not in_double:
            if idx == 0 or line[idx - 1].isspace():
                return line[:idx].rstrip()
    return line.rstrip()


def parse_scalar(raw: str):
    val = raw.strip()
    if not val:
        return ""
    if (val.startswith('"') and val.endswith('"')) or (val.startswith("'") and val.endswith("'")):
        if len(val) < 2:
            raise ValueError(f"Unclosed quote in scalar: {raw}")
        quote = val[0]
        inner = val[1:-1]
        if quote == "'":
            return inner.replace("''", "'")
        try:
            return json.loads(val)
        except json.JSONDecodeError:
            return inner.replace('\\"', '"').replace("\\\\", "\\")
    if val[0] in ('"', "'"):
        raise ValueError(f"Unclosed quote in scalar: {raw}")
    if val.startswith("[") and val.endswith("]"):
        inner = val[1:-1].strip()
        if not inner:
            return []
        return [parse_scalar(part) for part in inner.split(",")]
    if re.fullmatch(r"-?[0-9]+", val):
        return int(val)
    if val in ("true", "True", "TRUE"):
        return True
    if val in ("false", "False", "FALSE"):
        return False
    return val


def split_key_value(text: str, lineno: int) -> tuple[str, str]:
    in_single = False
    in_double = False
    for idx, ch in enumerate(text):
        if ch == "'" and not in_double:
            in_single = not in_single
        elif ch == '"' and not in_single:
            in_double = not in_double
        elif ch == ":" and not in_single and not in_double:
            if idx + 1 == len(text) or text[idx + 1].isspace():
                key = text[:idx].strip()
                if not key:
                    raise ValueError(f"Line {lineno}: empty mapping key")
                rest = text[idx + 1 :].strip()
                return str(parse_scalar(key)), rest
    raise ValueError(f"Line {lineno}: expected 'key: value' mapping entry, got {text!r}")


def tokenize_lines(raw_text: str) -> list[tuple[int, int, str]]:
    tokens: list[tuple[int, int, str]] = []
    for lineno, raw_line in enumerate(raw_text.splitlines(), start=1):
        if "\t" in raw_line[: len(raw_line) - len(raw_line.lstrip(" \t"))]:
            raise ValueError(f"Line {lineno}: tab character in indentation is invalid YAML")
        if raw_line.strip() in ("---", "..."):
            continue
        cleaned = strip_comment(raw_line)
        if not cleaned.strip():
            continue
        indent = len(cleaned) - len(cleaned.lstrip(" "))
        tokens.append((lineno, indent, cleaned.lstrip(" ")))
    return tokens


def collect_block_scalar(raw_lines: list[str], start_lineno: int, parent_indent: int, style: str) -> tuple[str, int]:
    collected: list[str] = []
    block_indent: int | None = None
    idx = start_lineno
    while idx < len(raw_lines):
        raw = raw_lines[idx]
        if not raw.strip():
            collected.append("")
            idx += 1
            continue
        indent = len(raw) - len(raw.lstrip(" "))
        if indent <= parent_indent:
            break
        if block_indent is None:
            block_indent = indent
        collected.append(raw[min(block_indent, len(raw)) :])
        idx += 1
    while collected and collected[-1] == "" and style.endswith("-"):
        collected.pop()
    text = "\n".join(collected)
    if style.startswith(">"):
        text = " ".join(part.strip() for part in collected if part.strip())
    return text, idx


def parse_yaml_stdlib(raw_text: str) -> dict:
    raw_lines = raw_text.splitlines()
    tokens = tokenize_lines(raw_text)
    if not tokens:
        raise ValueError("YAML document is empty")

    # Line-number lookup for block scalars
    token_idx_by_lineno = {lineno: i for i, (lineno, _, _) in enumerate(tokens)}

    def parse_node(pos: int, min_indent: int) -> tuple[object, int]:
        lineno, indent, text = tokens[pos]
        if text.startswith("- ") or text == "-":
            return parse_seq(pos, indent)
        return parse_map(pos, indent)

    def parse_seq(pos: int, seq_indent: int) -> tuple[list, int]:
        items: list = []
        while pos < len(tokens):
            lineno, indent, text = tokens[pos]
            if indent < seq_indent:
                break
            if indent > seq_indent:
                raise ValueError(f"Line {lineno}: unexpected indentation {indent} in sequence (expected {seq_indent})")
            if not (text.startswith("- ") or text == "-"):
                break
            after_dash = text[1:].lstrip(" ")
            dash_col = indent
            if not after_dash:
                pos += 1
                if pos >= len(tokens) or tokens[pos][1] <= dash_col:
                    items.append(None)
                else:
                    child, pos = parse_node(pos, dash_col + 1)
                    items.append(child)
                continue

            # Inline "- key: value" starts a mapping inside the list item
            if ":" in after_dash and (
                after_dash.endswith(":")
                or ": " in after_dash
            ):
                try:
                    k, v = split_key_value(after_dash, lineno)
                    item_indent = dash_col + 2
                    entry: dict = {}
                    if v in ("|", "|-", "|+", ">", ">-", ">+"):
                        scalar, next_raw = collect_block_scalar(raw_lines, lineno, dash_col, v)
                        entry[k] = scalar
                        pos += 1
                        while pos < len(tokens) and tokens[pos][0] <= next_raw:
                            pos += 1
                    elif v == "":
                        pos += 1
                        if pos < len(tokens) and tokens[pos][1] > item_indent:
                            child, pos = parse_node(pos, item_indent + 1)
                            entry[k] = child
                        elif pos < len(tokens) and tokens[pos][1] == item_indent and (
                            tokens[pos][2].startswith("- ") or tokens[pos][2] == "-"
                        ):
                            child, pos = parse_seq(pos, item_indent)
                            entry[k] = child
                        else:
                            entry[k] = None
                    else:
                        entry[k] = parse_scalar(v)
                        pos += 1

                    # Consume sibling keys aligned with item_indent (or deeper if nested block started inside)
                    if pos < len(tokens) and tokens[pos][1] == item_indent and not (
                        tokens[pos][2].startswith("- ") or tokens[pos][2] == "-"
                    ):
                        rest_map, pos = parse_map(pos, item_indent)
                        for rk, rv in rest_map.items():
                            if rk in entry:
                                raise ValueError(f"Duplicate mapping key {rk!r} in sequence item")
                            entry[rk] = rv
                    items.append(entry)
                    continue
                except ValueError:
                    pass

            items.append(parse_scalar(after_dash))
            pos += 1
        return items, pos

    def parse_map(pos: int, map_indent: int) -> tuple[dict, int]:
        mapping: dict = {}
        while pos < len(tokens):
            lineno, indent, text = tokens[pos]
            if indent < map_indent:
                break
            if indent > map_indent:
                raise ValueError(f"Line {lineno}: unexpected indentation {indent} in mapping (expected {map_indent})")
            if text.startswith("- ") or text == "-":
                break
            key, val_raw = split_key_value(text, lineno)
            if key in mapping:
                raise ValueError(f"Line {lineno}: duplicate mapping key {key!r}")
            if val_raw in ("|", "|-", "|+", ">", ">-", ">+"):
                scalar, next_raw = collect_block_scalar(raw_lines, lineno, indent, val_raw)
                mapping[key] = scalar
                pos += 1
                while pos < len(tokens) and tokens[pos][0] <= next_raw:
                    pos += 1
            elif val_raw == "":
                pos += 1
                if pos < len(tokens) and tokens[pos][1] > indent:
                    child, pos = parse_node(pos, indent + 1)
                    mapping[key] = child
                elif pos < len(tokens) and tokens[pos][1] == indent and (
                    tokens[pos][2].startswith("- ") or tokens[pos][2] == "-"
                ):
                    child, pos = parse_seq(pos, indent)
                    mapping[key] = child
                else:
                    mapping[key] = None
            else:
                mapping[key] = parse_scalar(val_raw)
                pos += 1
        return mapping, pos

    root, next_pos = parse_node(0, tokens[0][1])
    if next_pos != len(tokens):
        lineno, _, text = tokens[next_pos]
        raise ValueError(f"Line {lineno}: trailing unparsed token {text!r}")
    if not isinstance(root, dict):
        raise ValueError("Top-level F-Droid metadata must be a YAML mapping")
    _ = token_idx_by_lineno
    return root


def fail(msg: str) -> None:
    print(f"F-Droid validation failed: {msg}", file=sys.stderr)
    sys.exit(1)


path = Path(sys.argv[1])
raw_text = path.read_text(encoding="utf-8")

try:
    data = parse_yaml_stdlib(raw_text)
except Exception as exc:  # noqa: BLE001
    fail(f"YAML syntax error (stdlib parser): {exc}")

try:
    import yaml  # type: ignore

    pyyaml_data = yaml.safe_load(raw_text)
    if not isinstance(pyyaml_data, dict):
        fail("PyYAML parsed top-level value is not a mapping")
    data = pyyaml_data
except ModuleNotFoundError:
    pass
except Exception as exc:  # noqa: BLE001
    fail(f"YAML syntax error (PyYAML): {exc}")

categories = data.get("Categories")
if not isinstance(categories, list) or not categories or not all(
    isinstance(c, str) and c.strip() for c in categories
):
    fail("'Categories' must be a non-empty list of strings")

if data.get("License") != "GPL-3.0-or-later":
    fail(f"'License' must be 'GPL-3.0-or-later', found {data.get('License')!r}")

for field in ("AutoName", "Summary", "Description"):
    val = data.get(field)
    if not isinstance(val, str) or not val.strip():
        fail(f"'{field}' must be a non-empty string")
if len(data["Summary"].strip()) > 80:
    fail(f"'Summary' exceeds F-Droid 80-char limit ({len(data['Summary'].strip())} chars)")

if data.get("RepoType") != "git":
    fail(f"'RepoType' must be 'git', found {data.get('RepoType')!r}")

repo = data.get("Repo")
if not isinstance(repo, str) or not repo.startswith("https://") or "konnext" not in repo.lower():
    fail(f"'Repo' must be an HTTPS Konnext git URL, found {repo!r}")

builds = data.get("Builds")
if not isinstance(builds, list) or not builds:
    fail("'Builds' must be a non-empty list")

seen_codes: set[int] = set()
parsed_builds: list[tuple[str, int]] = []

for idx, build in enumerate(builds):
    if not isinstance(build, dict):
        fail(f"Builds[{idx}] must be a mapping")
    vname = build.get("versionName")
    if not isinstance(vname, str) or not vname.strip():
        fail(f"Builds[{idx}].versionName must be a non-empty string")
    vcode = build.get("versionCode")
    if isinstance(vcode, bool) or not isinstance(vcode, int) or vcode < 1:
        fail(f"Builds[{idx}].versionCode must be a positive integer, found {vcode!r}")
    if vcode in seen_codes:
        fail(f"Duplicate versionCode {vcode} in Builds[{idx}]")
    seen_codes.add(vcode)

    commit = build.get("commit")
    if not isinstance(commit, str) or not commit.strip():
        fail(f"Builds[{idx}].commit must be a non-empty string")

    if build.get("subdir") != "mobile/android":
        fail(f"Builds[{idx}].subdir must be 'mobile/android', found {build.get('subdir')!r}")

    gradle = build.get("gradle")
    gradle_ok = False
    if isinstance(gradle, list) and gradle:
        gradle_ok = all(
            (isinstance(g, str) and g.strip() and g.strip().lower() != "no") or g is True
            for g in gradle
        )
    elif (isinstance(gradle, str) and gradle.strip() and gradle.strip().lower() != "no") or gradle is True:
        gradle_ok = True
    if not gradle_ok:
        fail(f"Builds[{idx}].gradle must be enabled (e.g. ['yes'] or ['standard']), found {gradle!r}")

    prebuild = build.get("prebuild")
    if isinstance(prebuild, str):
        prebuild_cmds = [line.strip() for line in prebuild.splitlines() if line.strip()]
    elif isinstance(prebuild, list) and prebuild and all(isinstance(cmd, str) and cmd.strip() for cmd in prebuild):
        prebuild_cmds = [cmd.strip() for cmd in prebuild]
    else:
        fail(f"Builds[{idx}].prebuild must be a non-empty list of command strings")

    ndk_lines = [cmd for cmd in prebuild_cmds if "cargo ndk" in cmd or "cargo-ndk" in cmd]
    if not ndk_lines:
        fail(f"Builds[{idx}].prebuild must invoke cargo ndk to build JNI libraries")

    ndk_text = " ".join(ndk_lines)
    if not re.search(r"--features(?:=|\s+)(?:[^\s]*,)?proto-wire\b", ndk_text):
        fail(f"Builds[{idx}].prebuild cargo ndk invocation must enable '--features proto-wire'")

    required_abis = ("arm64-v8a", "armeabi-v7a", "x86_64")
    missing_abis = [
        abi
        for abi in required_abis
        if not re.search(rf"(?:-t|--target)(?:=|\s+){re.escape(abi)}\b", ndk_text)
    ]
    if missing_abis:
        fail(f"Builds[{idx}].prebuild cargo ndk invocation missing ABI(s): {', '.join(missing_abis)}")

    parsed_builds.append((vname.strip(), vcode))

current_version = data.get("CurrentVersion")
if not isinstance(current_version, str) or not current_version.strip():
    fail("'CurrentVersion' must be a non-empty string")
current_version = current_version.strip()

latest_vname, latest_vcode = max(parsed_builds, key=lambda item: item[1])
if current_version != latest_vname:
    fail(
        f"'CurrentVersion' ({current_version!r}) must match highest-versionCode build ({latest_vname!r}, code {latest_vcode})"
    )

if "CurrentVersionCode" in data:
    cvc = data["CurrentVersionCode"]
    if isinstance(cvc, bool) or not isinstance(cvc, int) or cvc < 1:
        fail(f"'CurrentVersionCode' must be a positive integer, found {cvc!r}")
    if (current_version, cvc) not in parsed_builds:
        fail(
            f"'CurrentVersion'/'CurrentVersionCode' ({current_version!r}, {cvc}) not found in Builds"
        )

print(
    f"F-Droid metadata valid: {path} (builds={len(parsed_builds)}, CurrentVersion={current_version}, License={data['License']})"
)
PY
