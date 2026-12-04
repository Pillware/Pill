#!/usr/bin/env python3

# REQUIREMENTS: Python 3.11+ (the bundle generator reads manifests with
#               `tomllib`) and PyYAML, and the Rust toolchain on PATH. A
#               `--shipping` run also needs the shipping toolchain
#               (`devops/ci_cd/build_shipping.py`), and a C# project needs
#               the .NET SDK. `--list-settings` needs neither toolchain.

# DESCRIPTION: Runs a project: one command that reads the project's settings and
#   starts the host the settings ask for.
#
#   The launcher reads only what decides the command - the modules the project
#   enables, which of them is a renderer, and the build options their entries
#   set - and never rewrites a file. The host owns the generated module
#   wrappers, so a `cargo run` this script starts writes them itself before the
#   first build.
#
#   The environment variable the host reads is `PROJECT_PATH`, so the command it
#   prints sets it: copy the line and it runs the same thing this script would.
#
#   `--list-settings` prints every key `project_settings.yaml` accepts, with its
#   default value and its description, instead of running anything. No setting
#   is written in this script: it scans the Rust sources under `modules/` and
#   reads what they declare - the `SettingSpec` lists of the host's own entries,
#   each module's `#[derive(PillSettings)]` struct, the build options in each
#   module's `Cargo.toml`, the project metadata keys, and the serde structs one
#   build target is read into, following their field types into nested structs
#   and enums. Every description is the declaration's own text or doc comment
#   summary. The script names only the kinds of declaration it starts from (the
#   `SCHEMA_CONSTRUCTOR` group of constants below). The output is valid YAML,
#   with each key's timing or value type and its description in a comment
#   above it. In a terminal it is colored: sections and values by type, with
#   every comment in gray and its leading timing or type bracket in a slightly
#   lighter gray. Piped or
#   redirected output, or a run with `NO_COLOR` set, stays plain, so it can be
#   saved or parsed as is.
#
# USAGE: python devops/tools/run_pill.py <project_path> [--editor] [--headless]
#          [--shipping] [--local_project_settings] [--print-command]
#        python devops/tools/run_pill.py --list-settings
#          <project_path>            the project directory, the one holding
#                                    `project_settings.yaml` (required, except
#                                    with `--list-settings`)
#          --editor                  run the editor instead of the game
#          --headless                run without a window, even when the
#                                    project enables a renderer
#          --shipping                build the project's shipping bundle instead
#                                    of running a development host
#          --local_project_settings  read `project_settings.local.yaml` too; a
#                                    shipping build ignores it unless asked
#          --print-command           print the command and exit without running
#                                    it
#          --list-settings           print every setting `project_settings.yaml`
#                                    accepts, with its default, and exit; takes
#                                    no project path and no other option
#
# EXAMPLE USAGE:
#   python devops/tools/run_pill.py examples/pills/pills_rust
#   python devops/tools/run_pill.py examples/headless/headless_rust --print-command
#   python devops/tools/run_pill.py devops/tests/projects/native --editor
#   python devops/tools/run_pill.py examples/cube/cube_rust --shipping
#   python devops/tools/run_pill.py --list-settings

# --- SCRIPT ---

# Standard library
import json
import os
import re
import subprocess
import sys
import textwrap
import tomllib
from dataclasses import dataclass
from pathlib import Path
from typing import Dict, List, Optional, Tuple

# Locations, relative to the repository root.
WORKSPACE_DIRECTORY = Path("modules")
SHIPPING_SCRIPT = Path("devops") / "ci_cd" / "build_shipping.py"
GENERATOR_SCRIPT = Path("devops") / "tools" / "generate_shipping_bundle.py"
# The frontend crates a run starts.
GAME_PACKAGE = "pill_standalone"
EDITOR_PACKAGE = "pill_editor"
# The cargo feature a window needs: the loop, the input and the renderer
# attach live behind it.
RENDERING_FEATURE = "rendering"


def repository_root() -> Path:
    """The repository root, located from this script."""
    return Path(__file__).resolve().parent.parent.parent


def load_generator(root: Path):
    """Imports the bundle generator, whose settings readers this script shares.

    One reader serves the shipping build and this launcher, so a project that
    runs under one runs under the other.
    """
    sys.path.insert(0, str(root / GENERATOR_SCRIPT.parent))
    try:
        import generate_shipping_bundle  # noqa: E402 - the path is set above
    finally:
        sys.path.pop(0)
    return generate_shipping_bundle


def parse_arguments(argv):
    """Splits the command line into the project path and the flags.

    The project path is `None` only for `--list-settings`, which reads the
    engine's declarations rather than a project.
    """
    flags = {
        "editor": False,
        "headless": False,
        "shipping": False,
        "local_project_settings": False,
        "print_command": False,
        "list_settings": False,
    }
    positional = []
    for argument in argv:
        if argument == "--editor":
            flags["editor"] = True
        elif argument == "--headless":
            flags["headless"] = True
        elif argument == "--shipping":
            flags["shipping"] = True
        elif argument == "--local_project_settings":
            flags["local_project_settings"] = True
        elif argument == "--print-command":
            flags["print_command"] = True
        elif argument == "--list-settings":
            flags["list_settings"] = True
        elif argument.startswith("-"):
            raise ValueError(f"unknown option {argument}")
        else:
            positional.append(argument)
    # The settings list describes the engine, not one project, so a project
    # path or a run option beside it would be silently ignored: refuse both.
    if flags["list_settings"]:
        other_flags = [name for name, value in flags.items() if value and name != "list_settings"]
        if positional or other_flags:
            raise ValueError("--list-settings takes no project path and no other option")
        return None, flags
    if len(positional) != 1:
        raise ValueError(
            "one project path is required: the directory holding "
            "project_settings.yaml"
        )
    return positional[0], flags


def resolve_project(root: Path, project_path: str) -> Path:
    """The project directory, resolved against the working directory or the root."""
    candidate = (Path.cwd() / project_path).resolve()
    if candidate.is_dir():
        return candidate
    from_root = (root / project_path).resolve()
    if from_root.is_dir():
        return from_root
    raise ValueError(f"no project directory at {project_path}")


def describe_command(command, environment) -> str:
    """One copyable line: the environment it needs, then the command."""
    prefix = " ".join(f"{name}={value}" for name, value in environment.items())
    return f"{prefix} {' '.join(str(part) for part in command)}"


def build_host_command(generator, project_root: Path, flags) -> list:
    """The `cargo run` the project's settings ask for.

    A window needs the `rendering` feature and nothing else decides it: a
    project that enables a renderer gets one unless `--headless` says no, and a
    project that enables none is headless by construction. The module features
    are the host's business - its generated wrappers carry them - so they never
    appear here.
    """
    package = EDITOR_PACKAGE if flags["editor"] else GAME_PACKAGE
    draws = False
    if not flags["headless"]:
        draws = generator.load_renderer(project_root) is not None
    command = ["cargo", "run", "-p", package]
    if draws:
        command += ["--features", RENDERING_FEATURE]
    return command


def build_shipping_command(root: Path, project_root: Path, flags) -> list:
    """The shipping build the flags ask for, with its project path."""
    command = [
        sys.executable,
        str(root / SHIPPING_SCRIPT),
        "--project",
        str(project_root),
    ]
    if flags["local_project_settings"]:
        command.append("--local_project_settings")
    return command


# =============================================================================
# Settings list: where the declarations start
# =============================================================================

# The kinds of declaration the settings list starts from. Each names a Rust
# construct or item, never a setting: every key, default and description is
# read from what these declare.
#
# The constructor of an entry's schema. A call whose first argument is a string
# literal declares a top-level entry, such as `host` or `engine`.
SCHEMA_CONSTRUCTOR = "ModuleSettingsSchema::new"
# The derive that declares a module's settings, and its struct attribute.
SETTINGS_DERIVE = "PillSettings"
SETTINGS_DERIVE_ATTRIBUTE = "pill"
# The type of one declared setting: its `new` sets the default timing and its
# `enabled` is the switch every entry declares first.
SETTING_SPEC_TYPE = "SettingSpec"
# The enum of timings: `as_str` names each one and its variants explain them.
TIMING_ENUM = "ApplyTiming"
# The timing variant a module build option has, because each one is a cargo
# feature.
BUILD_TIMING_VARIANT = "Build"
# The constant listing the project metadata keys with their descriptions.
METADATA_CONSTANT = "PROJECT_METADATA_KEYS"
# The constants naming the settings file and its local override.
SETTINGS_FILE_CONSTANT = "PROJECT_SETTINGS_FILE"
LOCAL_SETTINGS_FILE_CONSTANT = "PROJECT_SETTINGS_LOCAL_FILE"
# The method whose documentation states how an environment variable names a
# setting.
ENVIRONMENT_VARIABLE_METHOD = "environment_variable"
# The struct whose fields are top-level maps of named entries (`targets:`).
# Each field's documentation links the struct one entry is read into.
MAP_SECTIONS_STRUCT = "TargetsSection"
# The top-level key module entries sit under, as the settings document reads it.
MODULES_KEY = "modules"
# The manifest table a module declares its build options in. Its last name is
# also the key the options sit under in the module's entry.
BUILD_OPTIONS_TABLE = ("package", "metadata", "pill", "settings", "build")
# The suffix every editor crate's package name carries. An editor crate is
# never listed under `modules:`, so the settings list leaves it out.
EDITOR_CRATE_SUFFIX = "_editor"

# Folders a source scan skips: build output, host-generated wrappers,
# integration tests and example projects declare nothing a project's settings
# file reads, and test fixtures there would read as real settings.
SKIPPED_SOURCE_DIRECTORIES = frozenset(("target", "generated", "tests", "examples", "benches"))
# The width a description comment is wrapped to, indentation included.
COMMENT_WIDTH = 100

# Rust's own types, which the type reader never looks up as declarations.
INTEGER_TYPES = {"i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize"}
FLOAT_TYPES = {"f32", "f64"}
TEXT_TYPES = {"String", "str", "PathBuf", "Path"}
LIST_TYPES = {"Vec", "HashSet", "BTreeSet", "VecDeque"}
MAP_TYPES = {"HashMap", "BTreeMap", "Mapping", "IndexMap"}
STANDARD_TYPES = INTEGER_TYPES | FLOAT_TYPES | TEXT_TYPES | LIST_TYPES | MAP_TYPES | {"bool", "Option", "Box", "Value"}

# One Rust comment, string literal or character literal. A scan steps over
# these, so a bracket, quote or keyword inside one is never read as code.
RUST_LITERAL_OR_COMMENT = re.compile(
    r"//[^\n]*"
    r"|/\*.*?\*/"
    r'|r(?P<hashes>#*)".*?"(?P=hashes)'
    r'|"(?:\\.|[^"\\])*"'
    r"|'(?:\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F]{1,6}\}|.)|[^\\'\n])'",
    re.DOTALL,
)
# A `#[cfg(test)]` module with a body, whose declarations are test fixtures.
TEST_MODULE = re.compile(
    r"#\[cfg\(test\)\]\s*(?:#\[[^\]]*\]\s*)*(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*\{"
)
# The start of a raw string literal (`r"`, `r#"`, ...), capturing its hashes.
RAW_STRING_START = re.compile(r'r(#*)"')
# A builder call chained after a setting constructor, up to its `(`.
CHAINED_BUILDER = re.compile(r"\s*\.\s*(with_\w+)\s*\(")
# A documentation link to a code item: [`Name`] or [`path::Name`].
DOCUMENTATION_LINK = re.compile(r"\[`([\w:]+)`\](?:\([^)]*\))?")


# =============================================================================
# Settings list: reading Rust source
# =============================================================================


def skip_string_or_comment(text: str, index: int) -> Optional[int]:
    """Returns the index just past a comment, string or character literal that
    starts at `index`, or None when none starts there."""
    if text[index] not in "/\"'r":
        return None
    match = RUST_LITERAL_OR_COMMENT.match(text, index)
    return match.end() if match else None


def read_string_literal(text: str, index: int) -> Tuple[str, int]:
    """Reads the Rust string literal starting at `index`.

    Returns its value and the index just past it. Handles the escapes a
    description uses, including a `\\` at the end of a line, which joins the
    next line without its leading whitespace, and raw strings (`r"..."`,
    `r#"..."#`).
    """
    raw_match = RAW_STRING_START.match(text, index)
    # A raw string ends at the quote followed by the same number of hashes.
    if raw_match:
        hashes = raw_match.group(1)
        start = raw_match.end()
        end = text.find('"' + hashes, start)
        if end == -1:
            raise ValueError("a raw string literal is not closed")
        return text[start:end], end + 1 + len(hashes)
    if text[index] != '"':
        raise ValueError(f"expected a string literal at: {text[index:index + 40]!r}")
    escapes = {"n": "\n", "t": "\t", "r": "\r", "0": "\0", "\\": "\\", '"': '"', "'": "'"}
    value = []
    position = index + 1
    # Walk the literal one character at a time, turning each escape into the
    # character it stands for.
    while position < len(text):
        character = text[position]
        if character == '"':
            return "".join(value), position + 1
        if character != "\\":
            value.append(character)
            position += 1
            continue
        escaped = text[position + 1] if position + 1 < len(text) else ""
        if escaped == "\n" or escaped == "\r":
            # A line continuation: drop the line break and the next line's
            # leading whitespace.
            position += 2
            while position < len(text) and text[position] in " \t\r\n":
                position += 1
            continue
        value.append(escapes.get(escaped, escaped))
        position += 2
    raise ValueError("a string literal is not closed")


def matching_close(text: str, open_index: int) -> int:
    """Returns the index of the bracket that closes the one at `open_index`.

    Parentheses, square brackets and braces all count, and strings, character
    literals and comments are skipped.
    """
    depth = 0
    position = open_index
    while position < len(text):
        skipped = skip_string_or_comment(text, position)
        if skipped is not None:
            position = skipped
            continue
        if text[position] in "([{":
            depth += 1
        elif text[position] in ")]}":
            depth -= 1
            if depth == 0:
                return position
        position += 1
    raise ValueError("a bracket is not closed")


def split_top_level_spans(text: str, start: int, end: int, angle_brackets: bool = False) -> List[Tuple[int, int]]:
    """The spans of `text[start:end]` between the commas that are not inside
    brackets, strings or comments, without empty spans.

    With `angle_brackets`, `<` and `>` count as brackets too, which is what a
    type's generic arguments need.
    """
    opening = "([{<" if angle_brackets else "([{"
    closing = ")]}>" if angle_brackets else ")]}"
    spans = []
    depth = 0
    piece_start = start
    position = start
    while position < end:
        skipped = skip_string_or_comment(text, position)
        if skipped is not None:
            position = skipped
            continue
        character = text[position]
        if character in opening:
            depth += 1
        elif character in closing:
            depth -= 1
        elif character == "," and depth == 0:
            spans.append((piece_start, position))
            piece_start = position + 1
        position += 1
    spans.append((piece_start, end))
    return [(span_start, span_end) for span_start, span_end in spans if text[span_start:span_end].strip()]


def split_top_level(text: str, angle_brackets: bool = False) -> List[str]:
    """`text` split at its top-level commas, each piece stripped."""
    return [text[start:end].strip() for start, end in split_top_level_spans(text, 0, len(text), angle_brackets)]


def string_value(expression: str) -> str:
    """The value of an expression that is one string literal."""
    value, end = read_string_literal(expression.strip(), 0)
    if expression.strip()[end:].strip():
        raise ValueError(f"expected one string literal, found {expression!r}")
    return value


def text_value(expression: str, sources: List["RustSource"]) -> str:
    """The text an expression stands for: a string literal, or the name of a
    text constant the sources declare, such as `ENABLED_KEY`."""
    expression = expression.strip()
    if not re.fullmatch(r"[\w:]+", expression):
        return string_value(expression)
    return text_constant(sources, expression.rsplit("::", 1)[-1])[0]


def text_constant(sources: List["RustSource"], name: str) -> Tuple[str, "RustItem"]:
    """The text a constant holds, and its first definition.

    Several crates may declare the same constant, such as the settings file's
    name; that is one fact when every copy holds the same text, and an error
    when they disagree.
    """
    definitions = find_definitions(sources, "const", name)
    values = {string_value(const_initializer(definition)) for definition in definitions}
    if len(values) != 1:
        places = ", ".join(str(definition.source.path) for definition in definitions) or "nowhere"
        raise ValueError(f"expected one text for `const {name}`, found {sorted(values)} in: {places}")
    return values.pop(), definitions[0]


def code_view(text: str) -> str:
    """`text` with its comments and `#[cfg(test)]` modules replaced by spaces.

    The result has the same length and the same line breaks, so a position in
    it is the same position in `text`: declarations are searched in the view,
    and their doc comments are read from `text`.
    """
    pieces = []
    position = 0
    # Blank every comment; strings and character literals stay as written.
    for token in RUST_LITERAL_OR_COMMENT.finditer(text):
        if token.group(0).startswith(("//", "/*")):
            pieces.append(text[position : token.start()])
            pieces.append(re.sub(r"[^\n]", " ", token.group(0)))
            position = token.end()
    pieces.append(text[position:])
    code = "".join(pieces)
    # Blank each test module whole; its fixtures are not declarations.
    test_module = TEST_MODULE.search(code)
    while test_module is not None:
        close = matching_close(code, test_module.end() - 1)
        blank = re.sub(r"[^\n]", " ", code[test_module.start() : close + 1])
        code = code[: test_module.start()] + blank + code[close + 1 :]
        test_module = TEST_MODULE.search(code, test_module.start() + 1)
    return code


@dataclass
class RustSource:
    """One Rust source file, as written and as its code view."""

    path: Path
    text: str
    # The code view, computed the first time a search needs it.
    cached_code: Optional[str] = None

    @property
    def code(self) -> str:
        """The file's code view (see `code_view`)."""
        if self.cached_code is None:
            self.cached_code = code_view(self.text)
        return self.cached_code


@dataclass
class RustItem:
    """One declaration found in the sources: where it is and what precedes it."""

    source: RustSource
    # Where the item's keyword or the searched construct starts.
    start: int
    # Where the match that found it ends.
    end: int


@dataclass
class RustMember:
    """One field of a struct or one variant of an enum."""

    name: str
    # The field's type as written, or "" for a variant.
    type_text: str
    # The doc comment lines, without their `///`.
    documentation: List[str]
    # The contents of each `#[...]` attribute, such as `serde(default)`.
    attributes: List[str]
    # Whether a variant carries data, which a settings file cannot write as a name.
    carries_data: bool = False


def load_rust_sources(root: Path) -> List[RustSource]:
    """Every Rust source under `modules/`, in path order, skipping the folders
    that hold build output, generated wrappers, tests and examples."""
    sources = []
    # Walk the tree, pruning skipped and hidden folders before descending.
    for directory, subdirectories, files in os.walk(root / WORKSPACE_DIRECTORY):
        subdirectories[:] = sorted(
            name for name in subdirectories
            if name not in SKIPPED_SOURCE_DIRECTORIES and not name.startswith(".")
        )
        for file_name in sorted(files):
            if file_name.endswith(".rs"):
                path = Path(directory) / file_name
                sources.append(RustSource(path, path.read_text(encoding="utf-8", errors="replace")))
    return sources


def find_items(sources: List[RustSource], pattern: str, needle: str) -> List[RustItem]:
    """Every match of `pattern` in the code views of the sources that contain
    `needle`. The needle is a plain substring check, so most files are never
    turned into a code view."""
    compiled = re.compile(pattern)
    found = []
    for source in sources:
        if needle not in source.text:
            continue
        for match in compiled.finditer(source.code):
            found.append(RustItem(source, match.start(), match.end()))
    return found


def find_definitions(sources: List[RustSource], keyword: str, name: str) -> List[RustItem]:
    """The definitions of `keyword name`, such as `struct ProfileOverride`."""
    return find_items(sources, rf"\b{keyword}\s+{re.escape(name)}\b", name)


def find_unique_definition(sources: List[RustSource], keyword: str, name: str) -> RustItem:
    """The one definition of `keyword name`; none or several is an error,
    because the list would otherwise describe the wrong declaration."""
    definitions = find_definitions(sources, keyword, name)
    if len(definitions) != 1:
        places = ", ".join(str(item.source.path) for item in definitions) or "nowhere"
        raise ValueError(f"expected one `{keyword} {name}` in the Rust sources, found it in: {places}")
    return definitions[0]


def find_method(sources: List[RustSource], type_name: str, method_name: str) -> RustItem:
    """The one method `method_name` inside an `impl` block of `type_name`."""
    found = []
    for block in find_items(sources, rf"\bimpl\b[^{{;]*?\b{re.escape(type_name)}\s*\{{", type_name):
        code = block.source.code
        block_end = matching_close(code, block.end - 1)
        method = re.compile(rf"\bfn\s+{re.escape(method_name)}\b").search(code, block.end, block_end)
        if method is not None:
            found.append(RustItem(block.source, method.start(), method.end()))
    if len(found) != 1:
        raise ValueError(f"expected one `{type_name}::{method_name}` in the Rust sources, found {len(found)}")
    return found[0]


def body_span(item: RustItem) -> Tuple[int, int]:
    """The span inside the first brace block after `item`: a struct's fields,
    an enum's variants or a function's body."""
    code = item.source.code
    open_index = code.index("{", item.end)
    return open_index + 1, matching_close(code, open_index)


def item_preamble(item: RustItem) -> str:
    """The text between the previous item and `item`: its doc comments and
    attributes, as written."""
    code = item.source.code
    boundary = max(code.rfind(character, 0, item.start) for character in ";{}") + 1
    return item.source.text[boundary : item.start]


def documentation_lines(text: str) -> List[str]:
    """The `///` lines of `text`, without their marker and one space after it."""
    lines = []
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("///"):
            content = stripped[3:]
            lines.append(content[1:] if content.startswith(" ") else content)
    return lines


def documentation_summary(lines: List[str]) -> str:
    """The summary of a doc comment: its first paragraph on one line, with
    code links written as plain code (`[`Self::name`]` becomes `name`)."""
    paragraph = []
    for line in lines:
        if not line.strip():
            if paragraph:
                break
            continue
        paragraph.append(line.strip())
    summary = " ".join(paragraph)
    return DOCUMENTATION_LINK.sub(lambda link: f"`{link.group(1).rsplit('::', 1)[-1]}`", summary)


def documentation_links(lines: List[str]) -> List[str]:
    """The item names a doc comment links to, last path segment only."""
    return [link.rsplit("::", 1)[-1] for link in DOCUMENTATION_LINK.findall("\n".join(lines))]


def read_members(item: RustItem) -> List[RustMember]:
    """The fields of a struct, or the variants of an enum, in order."""
    source = item.source
    start, end = body_span(item)
    members = []
    # A field's generic type holds commas of its own, so `<` and `>` nest too.
    for span_start, span_end in split_top_level_spans(source.code, start, end, angle_brackets=True):
        code_piece = source.code[span_start:span_end]
        attributes = []
        declaration = []
        position = 0
        # Separate the member's attributes from its declaration.
        while position < len(code_piece):
            if code_piece.startswith("#[", position):
                close = matching_close(code_piece, position + 1)
                attributes.append(code_piece[position + 2 : close].strip())
                position = close + 1
                continue
            declaration.append(code_piece[position])
            position += 1
        declaration_text = "".join(declaration).strip()
        field_match = re.fullmatch(r"(?:pub(?:\([^)]*\))?\s+)?(\w+)\s*:\s*(.+)", declaration_text, re.DOTALL)
        variant_match = re.match(r"(\w+)\s*(.*)", declaration_text, re.DOTALL)
        documentation = documentation_lines(source.text[span_start:span_end])
        if field_match:
            members.append(RustMember(field_match.group(1), field_match.group(2).strip(), documentation, attributes))
        elif variant_match:
            members.append(
                RustMember(variant_match.group(1), "", documentation, attributes, carries_data=bool(variant_match.group(2).strip()))
            )
    return members


def attribute_arguments(attributes: List[str], attribute_name: str) -> Dict[str, object]:
    """The arguments of every `#[attribute_name(...)]` among `attributes`:
    `key = "text"` gives the text, a bare flag such as `default` gives True."""
    values: Dict[str, object] = {}
    for attribute in attributes:
        match = re.fullmatch(rf"{attribute_name}\s*\((.*)\)", attribute, re.DOTALL)
        if match is None:
            continue
        for argument in split_top_level(match.group(1)):
            name, separator, value = argument.partition("=")
            if not separator:
                values[name.strip()] = True
                continue
            value = value.strip()
            values[name.strip()] = string_value(value) if value.startswith('"') else value
    return values


def preamble_attributes(item: RustItem) -> List[str]:
    """The contents of the `#[...]` attributes written before `item`."""
    preamble_code = item.source.code[item.start - len(item_preamble(item)) : item.start]
    attributes = []
    for attribute in re.finditer(r"#\[", preamble_code):
        close = matching_close(preamble_code, attribute.end() - 1)
        attributes.append(preamble_code[attribute.end() : close].strip())
    return attributes


def renamed(name: str, rule: Optional[object]) -> str:
    """`name` as serde's `rename_all` rule spells it in a settings file."""
    words = re.findall(r"[A-Z]?[a-z0-9]+|[A-Z]+(?![a-z])", name) or [name]
    if rule == "snake_case":
        return "_".join(word.lower() for word in words)
    if rule == "kebab-case":
        return "-".join(word.lower() for word in words)
    if rule == "SCREAMING_SNAKE_CASE":
        return "_".join(word.upper() for word in words)
    if rule == "lowercase":
        return name.lower()
    if rule == "UPPERCASE":
        return name.upper()
    if rule == "camelCase":
        return words[0].lower() + "".join(word.capitalize() for word in words[1:])
    return name


def const_initializer(item: RustItem) -> str:
    """The code between a constant's `=` and its closing `;`."""
    code = item.source.code
    equals = code.index("=", item.end)
    position = equals + 1
    # Walk to the `;` that ends the item, stepping over nested brackets.
    while position < len(code) and code[position] != ";":
        if code[position] in "([{":
            position = matching_close(code, position)
        position += 1
    return code[equals + 1 : position].strip()


def parse_struct_literal(expression: str) -> Dict[str, str]:
    """The fields of a struct literal such as `Key { key: "a", value: 1 }`,
    as the expressions written for them."""
    open_index = expression.index("{")
    fields = {}
    for piece in split_top_level(expression[open_index + 1 : matching_close(expression, open_index)]):
        name, _, value = piece.partition(":")
        fields[name.strip()] = value.strip()
    return fields


# =============================================================================
# Settings list: settings entries
# =============================================================================


@dataclass
class DeclaredSetting:
    """One key a settings entry accepts, as its declaration states it."""

    # The group the key sits in inside its entry, or "" for a key directly
    # under the entry.
    group: str
    # The key's name.
    key: str
    # The default value, already written as YAML.
    default: str
    # What the key does, as the declaration describes it.
    description: str
    # When a changed value takes effect, by the timing's name.
    timing: str
    # The smallest and largest value the key accepts, as the declaration
    # writes them, or None when it sets no bound.
    minimum: Optional[str] = None
    maximum: Optional[str] = None


@dataclass
class SettingFacts:
    """What every setting declaration shares, read from the settings model."""

    # Each timing's name by its variant, such as {"Live": "live"}.
    timing_names: Dict[str, str]
    # Each timing's explanation by its name.
    timing_descriptions: Dict[str, str]
    # The timing a setting has when its declaration names none.
    default_timing: str
    # The `enabled` switch every entry declares first.
    enabled: Optional[DeclaredSetting] = None


def read_setting_facts(sources: List[RustSource]) -> SettingFacts:
    """Reads the timings and the `enabled` switch from the settings model."""
    timing_enum = find_unique_definition(sources, "enum", TIMING_ENUM)
    timing_text = find_method(sources, TIMING_ENUM, "as_str")
    names_start, names_end = body_span(timing_text)
    timing_names = dict(
        re.findall(rf"{TIMING_ENUM}::(\w+)\s*=>\s*\"(\w+)\"", timing_text.source.code[names_start:names_end])
    )
    timing_descriptions = {
        timing_names[member.name]: documentation_summary(member.documentation)
        for member in read_members(timing_enum)
        if member.name in timing_names
    }
    # The constructor's body names the timing a plain declaration gets.
    constructor = find_method(sources, SETTING_SPEC_TYPE, "new")
    constructor_start, constructor_end = body_span(constructor)
    default_variant = re.search(
        rf"timing\s*:\s*{TIMING_ENUM}::(\w+)", constructor.source.code[constructor_start:constructor_end]
    )
    if default_variant is None:
        raise ValueError(f"`{SETTING_SPEC_TYPE}::new` sets no timing")
    facts = SettingFacts(timing_names, timing_descriptions, timing_names[default_variant.group(1)])
    enabled = find_method(sources, SETTING_SPEC_TYPE, "enabled")
    enabled_start, enabled_end = body_span(enabled)
    declared = read_setting_specs(enabled.source.code[enabled_start:enabled_end], facts, r"Self::(new)", sources)
    if len(declared) != 1:
        raise ValueError(f"`{SETTING_SPEC_TYPE}::enabled` does not build one setting")
    facts.enabled = declared[0]
    return facts


def yaml_from_setting_default(expression: str) -> str:
    """Writes a `SettingDefault::...` expression as a YAML value."""
    match = re.fullmatch(r"\s*SettingDefault::(\w+)\s*(?:\((.*)\))?\s*", expression, re.DOTALL)
    if match is None:
        raise ValueError(f"not a SettingDefault: {expression!r}")
    variant, argument = match.group(1), (match.group(2) or "").strip()
    if variant in ("Bool", "Integer", "Float"):
        return argument
    if variant == "Text":
        return json.dumps(string_value(argument))
    if variant == "List":
        items = split_top_level(argument.lstrip("&").strip()[1:-1])
        return json.dumps([string_value(item) for item in items])
    if variant == "EmptyTable":
        return "{}"
    raise ValueError(f"unknown SettingDefault variant {variant}")


def read_setting_specs(
    text: str, facts: SettingFacts, constructor: str, sources: List[RustSource]
) -> List[DeclaredSetting]:
    """Reads every setting `constructor` builds in `text`, with the builder
    calls chained after it (`with_timing`, `with_range`, ...).

    `constructor` is a pattern whose group names the constructor: `new` takes
    the four declared values and `enabled` is the shared switch. A text value
    written as a constant's name is looked up in `sources`.
    """
    settings = []
    for match in re.finditer(constructor + r"\s*\(", text):
        open_index = match.end() - 1
        close_index = matching_close(text, open_index)
        # `enabled()` is the switch every entry declares first.
        if match.group(1) == "enabled":
            setting = DeclaredSetting(**vars(facts.enabled))
        else:
            arguments = split_top_level(text[open_index + 1 : close_index])
            if len(arguments) != 4:
                raise ValueError(f"a setting constructor takes four arguments: {arguments!r}")
            setting = DeclaredSetting(
                group=text_value(arguments[0], sources),
                key=text_value(arguments[1], sources),
                default=yaml_from_setting_default(arguments[2]),
                description=text_value(arguments[3], sources),
                timing=facts.default_timing,
            )
        # Follow the builder calls chained after the constructor.
        position = close_index + 1
        while True:
            chained = CHAINED_BUILDER.match(text, position)
            if chained is None:
                break
            chained_open = chained.end() - 1
            chained_close = matching_close(text, chained_open)
            apply_builder_call(setting, chained.group(1), text[chained_open + 1 : chained_close], facts)
            position = chained_close + 1
        settings.append(setting)
    return settings


def apply_builder_call(setting: DeclaredSetting, method: str, arguments_text: str, facts: SettingFacts) -> None:
    """Applies one chained builder call (`with_timing`, `with_range`, ...) to
    `setting`. A builder this reader does not know changes nothing."""
    arguments = split_top_level(arguments_text)
    if method == "with_timing":
        setting.timing = facts.timing_names.get(arguments[0].rsplit("::", 1)[-1], arguments[0])
    elif method == "with_range":
        setting.minimum, setting.maximum = clean_bound(arguments[0]), clean_bound(arguments[1])
    elif method == "with_minimum":
        setting.minimum = clean_bound(arguments[0])
    elif method == "with_maximum":
        setting.maximum = clean_bound(arguments[0])


def clean_bound(expression: str) -> str:
    """A bound as a person writes it: `(1) as f64` becomes `1`."""
    expression = re.sub(r"\s+as\s+f64\s*$", "", expression.strip())
    while expression.startswith("(") and matching_close(expression, 0) == len(expression) - 1:
        expression = expression[1:-1].strip()
    return expression


def read_schema_entries(sources: List[RustSource], facts: SettingFacts) -> List[Tuple[str, str, List[DeclaredSetting]]]:
    """Every top-level entry a `ModuleSettingsSchema` declares by name, with
    the doc summary of the item holding it and its settings, in source order."""
    entries = []
    pattern = re.escape(SCHEMA_CONSTRUCTOR) + r'\s*\(\s*"'
    for item in find_items(sources, pattern, SCHEMA_CONSTRUCTOR):
        code = item.source.code
        open_index = code.index("(", item.start)
        arguments = split_top_level(code[open_index + 1 : matching_close(code, open_index)])
        settings = read_setting_specs(
            arguments[1], facts, re.escape(SETTING_SPEC_TYPE) + r"::(new|enabled)", sources
        )
        description = documentation_summary(documentation_lines(item_preamble(item)))
        entries.append((string_value(arguments[0]), description, settings))
    return entries


def default_for_settings_field(field_type: str, written_default: Optional[str]) -> str:
    """The YAML default of a settings field: the one it writes, or the zero
    value of its type, which is what the derive gives a field that writes none."""
    type_name = field_type.strip().rsplit("::", 1)[-1]
    if type_name in TEXT_TYPES:
        return json.dumps(written_default if written_default is not None else "")
    if written_default is not None:
        return written_default
    if type_name == "bool":
        return "false"
    if type_name in INTEGER_TYPES:
        return "0"
    if type_name in FLOAT_TYPES:
        return "0.0"
    raise ValueError(f"a settings field cannot have the type {field_type}")


def read_derived_entries(sources: List[RustSource], facts: SettingFacts) -> List[Tuple[str, str, List[DeclaredSetting]]]:
    """Every `#[derive(PillSettings)]` struct: its module, its doc summary and
    its settings - `enabled` first, which the derive adds, then one per field."""
    entries = []
    for derive in find_items(sources, r"#\[derive\s*\(", SETTINGS_DERIVE):
        code = derive.source.code
        derive_close = matching_close(code, derive.end - 1)
        if SETTINGS_DERIVE not in re.findall(r"\w+", code[derive.end : derive_close]):
            continue
        struct_match = re.compile(r"\bstruct\s+\w+").search(code, derive_close)
        if struct_match is None:
            raise ValueError(f"{derive.source.path}: a {SETTINGS_DERIVE} derive is not followed by a struct")
        struct_item = RustItem(derive.source, struct_match.start(), struct_match.end())
        # The struct's own attribute sits between the derive and `struct`.
        between = code[derive_close + 1 : struct_match.start()]
        struct_attributes = attribute_arguments(
            [
                between[attribute.end() : matching_close(between, attribute.end() - 1)].strip()
                for attribute in re.finditer(r"#\[", between)
            ],
            SETTINGS_DERIVE_ATTRIBUTE,
        )
        module = struct_attributes.get("module")
        if not isinstance(module, str):
            raise ValueError(f"{derive.source.path}: a {SETTINGS_DERIVE} struct names no module")
        struct_group = struct_attributes.get("group", "")
        settings = [DeclaredSetting(**vars(facts.enabled))]
        # Each field is one setting; its attribute holds the declared values.
        for member in read_members(struct_item):
            values = attribute_arguments(member.attributes, SETTINGS_DERIVE_ATTRIBUTE)
            settings.append(
                DeclaredSetting(
                    group=str(values.get("group", struct_group)),
                    key=member.name,
                    default=default_for_settings_field(member.type_text, values.get("default")),
                    description=str(values.get("description", "")),
                    timing=str(values.get("timing", facts.default_timing)),
                    minimum=values.get("min"),
                    maximum=values.get("max"),
                )
            )
        description = documentation_summary(documentation_lines(item_preamble(derive)))
        entries.append((module, description, settings))
    return entries


def read_build_options(crate_directory: Path, facts: SettingFacts) -> List[DeclaredSetting]:
    """The build options a module's `Cargo.toml` declares, as settings of the
    group its manifest table is named after."""
    with (crate_directory / "Cargo.toml").open("rb") as handle:
        table = tomllib.load(handle)
    for name in BUILD_OPTIONS_TABLE:
        table = table.get(name, {}) if isinstance(table, dict) else {}
    return [
        DeclaredSetting(
            group=BUILD_OPTIONS_TABLE[-1],
            key=name,
            default=json.dumps(bool(option.get("default", False))),
            description=str(option.get("description", "")),
            timing=facts.timing_names[BUILD_TIMING_VARIANT],
        )
        for name, option in table.items()
    ]


def read_module_entries(
    root: Path, generator, sources: List[RustSource], facts: SettingFacts
) -> Tuple[List[Tuple[str, str, List[DeclaredSetting]]], List[str]]:
    """The modules a project can list under `modules:`.

    Returns the modules that declare settings or build options, with those
    settings, and the names of the modules whose only setting is `enabled`.
    Every runtime crate of every extension is a module the host can load, and
    a settings struct is filed under the module it names.
    """
    modules: Dict[str, Tuple[str, List[DeclaredSetting]]] = {}
    crate_directories = {}
    # Walk the extension crates the way the host's index finds them.
    for crate_directory in generator.extension_crate_directories(root):
        package_name = generator.declared_package_name(crate_directory)
        if package_name is None or package_name.endswith(EDITOR_CRATE_SUFFIX):
            continue
        crate_directories[package_name] = crate_directory
        modules[package_name] = ("", [DeclaredSetting(**vars(facts.enabled))])
    for module, description, settings in read_derived_entries(sources, facts):
        existing_description, existing = modules.get(module, ("", [DeclaredSetting(**vars(facts.enabled))]))
        modules[module] = (existing_description or description, existing + settings[1:])
    for package_name, crate_directory in crate_directories.items():
        modules[package_name][1].extend(read_build_options(crate_directory, facts))
    with_settings = [(name, description, settings) for name, (description, settings) in modules.items() if len(settings) > 1]
    enabled_only = [name for name, (_, settings) in modules.items() if len(settings) == 1]
    return with_settings, enabled_only


# =============================================================================
# Settings list: sections read into serde structs
# =============================================================================


class TypeReader:
    """Describes a Rust type the way a settings file writes it, looking up the
    structs and enums it names in the sources."""

    def __init__(self, sources: List[RustSource]):
        self.sources = sources

    def parse(self, type_text: str) -> Tuple[str, List]:
        """`type_text` as (name, arguments): `Option<Vec<String>>` becomes
        ("Option", [("Vec", [("String", [])])]) and a tuple becomes ("tuple", [...])."""
        text = re.sub(r"^&\s*(?:'\w+\s+)?(?:mut\s+)?", "", type_text.strip())
        if text.startswith("("):
            return "tuple", [self.parse(element) for element in split_top_level(text[1:-1], angle_brackets=True)]
        match = re.fullmatch(r"([\w:]+)\s*(?:<(.*)>)?", text, re.DOTALL)
        if match is None:
            return text, []
        arguments = split_top_level(match.group(2), angle_brackets=True) if match.group(2) else []
        return match.group(1).rsplit("::", 1)[-1], [self.parse(argument) for argument in arguments]

    def lookup(self, name: str, keyword: str) -> Optional[RustItem]:
        """The definition of a struct or enum the sources declare, preferring
        none for Rust's own types; the first in path order when several exist."""
        if name in STANDARD_TYPES:
            return None
        definitions = find_definitions(self.sources, keyword, name)
        return definitions[0] if definitions else None

    def enum_values(self, name: str) -> Optional[Tuple[List[str], Optional[str]]]:
        """The names an enum is written as in a settings file, and its
        `#[default]` one, or None when `name` is not an enum the sources
        declare."""
        item = self.lookup(name, "enum")
        if item is None:
            return None
        rule = attribute_arguments(preamble_attributes(item), "serde").get("rename_all")
        values = []
        default = None
        for member in read_members(item):
            if member.carries_data:
                continue
            written = attribute_arguments(member.attributes, "serde").get("rename", renamed(member.name, rule))
            values.append(str(written))
            if "default" in member.attributes:
                default = str(written)
        return values, default

    def constant_values(self, name: str) -> Optional[List[str]]:
        """The strings a constant array of text holds, or None when `name` is
        not one."""
        definitions = find_definitions(self.sources, "const", name)
        if not definitions:
            return None
        initializer = const_initializer(definitions[0])
        if not initializer.startswith("["):
            return None
        return [string_value(element) for element in split_top_level(initializer[1:-1])]

    def linked_values(self, documentation: List[str]) -> Optional[List[str]]:
        """The values a doc comment names by linking an enum or a constant
        list, such as [`Fallback`] or [`BUILT_IN_PROFILE_NAMES`]."""
        for link in documentation_links(documentation):
            enum = self.enum_values(link)
            if enum is not None:
                return enum[0]
            constant = self.constant_values(link)
            if constant is not None:
                return constant
        return None

    def hint(self, parsed: Tuple[str, List], documentation: List[str]) -> str:
        """What a value of this type looks like in a settings file."""
        name, arguments = parsed
        if name in ("Option", "Box") and arguments:
            return self.hint(arguments[0], documentation)
        if name in LIST_TYPES and arguments:
            inner = self.hint(arguments[0], documentation)
            return f"list of: {inner[len('one of: '):]}" if inner.startswith("one of: ") else f"list of {inner}"
        if name in MAP_TYPES:
            return "mapping"
        if name == "tuple":
            return f"list of {len(arguments)}: " + ", ".join(self.hint(argument, []) for argument in arguments)
        if name == "bool":
            return "true or false"
        if name in INTEGER_TYPES:
            return "whole number"
        if name in FLOAT_TYPES:
            return "number"
        if name in TEXT_TYPES:
            linked = self.linked_values(documentation)
            return f"one of: {', '.join(linked)}" if linked else "text"
        enum = self.enum_values(name)
        if enum is not None:
            return f"one of: {', '.join(enum[0])}"
        return "mapping"

    def default(self, parsed: Tuple[str, List]) -> str:
        """The YAML value a field of this type holds when the file leaves it out."""
        name, arguments = parsed
        if name == "Option":
            return "null"
        if name == "Box" and arguments:
            return self.default(arguments[0])
        if name in LIST_TYPES:
            return "[]"
        if name in MAP_TYPES:
            return "{}"
        if name == "tuple":
            return "[" + ", ".join(self.default(argument) for argument in arguments) + "]"
        if name == "bool":
            return "false"
        if name in INTEGER_TYPES:
            return "0"
        if name in FLOAT_TYPES:
            return "0.0"
        if name in TEXT_TYPES:
            return '""'
        enum = self.enum_values(name)
        if enum is not None and enum[1] is not None:
            return enum[1]
        return "null"

    def struct_lines(self, item: RustItem, indent: str) -> List[str]:
        """The YAML lines of a struct's fields: one key per field with its
        default, the field's type and doc summary in a comment above it, and a
        nested struct opened as a mapping of its own."""
        struct_rule = attribute_arguments(preamble_attributes(item), "serde").get("rename_all")
        lines = []
        for member in read_members(item):
            serde = attribute_arguments(member.attributes, "serde")
            if serde.get("skip") or serde.get("skip_deserializing"):
                continue
            key = str(serde.get("rename", renamed(member.name, struct_rule)))
            parsed = self.parse(member.type_text)
            summary = documentation_summary(member.documentation)
            nested = self.lookup(parsed[0], "struct") if not parsed[1] else None
            # A struct-typed field opens a mapping of its own fields.
            if nested is not None:
                if summary:
                    lines += comment_lines(summary, indent)
                lines.append(f"{indent}{key}:")
                lines += self.struct_lines(nested, indent + "  ")
                continue
            lines += comment_lines(f"[{self.hint(parsed, member.documentation)}] {summary}".strip(), indent)
            lines.append(f"{indent}{key}: {self.default(parsed)}")
        return lines


def map_section_lines(sources: List[RustSource]) -> List[str]:
    """The YAML lines of every top-level map of named entries, such as
    `targets:`: the section's description, then one `<name>:` placeholder
    holding the fields of the struct its documentation links."""
    reader = TypeReader(sources)
    sections = find_unique_definition(sources, "struct", MAP_SECTIONS_STRUCT)
    lines = []
    for member in read_members(sections):
        entry = next(
            (found for link in documentation_links(member.documentation)
             for found in [reader.lookup(link, "struct")] if found is not None),
            None,
        )
        if entry is None:
            raise ValueError(f"`{MAP_SECTIONS_STRUCT}::{member.name}` links no struct its entries are read into")
        lines.append("")
        lines.append(f"{member.name}:")
        lines += comment_lines(documentation_summary(member.documentation), "  ")
        lines.append("  <name>:")
        lines += reader.struct_lines(entry, "    ")
    return lines


# =============================================================================
# Settings list: console colors
# =============================================================================

ANSI_RESET = "\033[0m"
ANSI_BOLD = "\033[1m"
ANSI_DIM = "\033[2m"
ANSI_GREEN = "\033[32m"
ANSI_YELLOW = "\033[33m"
ANSI_BLUE = "\033[34m"
ANSI_MAGENTA = "\033[35m"
ANSI_CYAN = "\033[36m"
# Two fixed grays from the 256-color palette, rather than dimmed text, so the
# bracket is lighter than the description on every terminal: a comment's text,
# and the timing or type bracket that opens it.
COMMENT_GRAY = "\033[38;5;243m"
BRACKET_GRAY = "\033[38;5;247m"

# A value that is a number, integer or float, with an optional sign.
NUMBER_VALUE = re.compile(r"-?\d+(\.\d+)?([eE][-+]?\d+)?")


def enable_windows_ansi() -> bool:
    """Turns on ANSI color handling in a Windows console, returning whether
    it is on. Other systems handle ANSI colors already."""
    if os.name != "nt":
        return True
    try:
        import ctypes

        kernel32 = ctypes.windll.kernel32
        standard_output_handle = -11
        enable_virtual_terminal_processing = 0x0004
        handle = kernel32.GetStdHandle(standard_output_handle)
        mode = ctypes.c_uint32()
        if handle == 0 or kernel32.GetConsoleMode(handle, ctypes.byref(mode)) == 0:
            return False
        return kernel32.SetConsoleMode(handle, mode.value | enable_virtual_terminal_processing) != 0
    except (AttributeError, OSError):
        return False


def console_supports_color() -> bool:
    """Whether the settings list is colored: only for a terminal, and never
    when `NO_COLOR` is set, so piped or saved output stays plain YAML."""
    if os.getenv("NO_COLOR"):
        return False
    if not sys.stdout.isatty():
        return False
    return enable_windows_ansi()


def painted(text: str, color: str) -> str:
    """`text` in `color`, followed by a reset."""
    return f"{color}{text}{ANSI_RESET}" if text else ""


def colored_comment(comment: str, bracket_continues: bool) -> Tuple[str, bool]:
    """A comment in gray, with the bracket that opens it a little lighter.

    `bracket_continues` says the previous comment line ended inside an open
    bracket, as a long type list that wraps does; the bracket then runs on from
    the start of this line. Returns the colored comment and whether its bracket
    is still open at the end of the line.
    """
    marker, _, rest = comment.partition("# ")
    if not bracket_continues and not rest.startswith("["):
        return painted(comment, COMMENT_GRAY), False
    close = rest.find("]")
    if close == -1:
        return painted(marker + "# ", COMMENT_GRAY) + painted(rest, BRACKET_GRAY), True
    return (
        painted(marker + "# ", COMMENT_GRAY)
        + painted(rest[: close + 1], BRACKET_GRAY)
        + painted(rest[close + 1 :], COMMENT_GRAY),
        False,
    )


def colored_lines(lines: List[str]) -> List[str]:
    """Every line of the settings list colored (see `colored_line`), carrying an
    open comment bracket over to the comment line that continues it."""
    colored = []
    bracket_continues = False
    for line in lines:
        stripped = line.lstrip(" ")
        if stripped.startswith("#"):
            indent = line[: len(line) - len(stripped)]
            text, bracket_continues = colored_comment(stripped, bracket_continues)
            colored.append(indent + text)
            continue
        bracket_continues = False
        colored.append(colored_line(line))
    return colored


def colored_value(value: str) -> str:
    """A YAML value in the color of its type: booleans magenta, numbers
    yellow, text green, and empty values (`null`, `{}`, `[]`) dimmed."""
    if value in ("true", "false"):
        return painted(value, ANSI_MAGENTA)
    if value in ("null", "{}", "[]"):
        return painted(value, ANSI_DIM)
    if NUMBER_VALUE.fullmatch(value):
        return painted(value, ANSI_YELLOW)
    return painted(value, ANSI_GREEN)


def colored_line(line: str) -> str:
    """One line of the settings list, colored by what it is.

    A comment is gray, its opening bracket a little lighter (`colored_lines`
    handles a bracket that wraps onto the next line). A key with no value
    opens a section: the top-level entries in bold blue, the entries one level
    in (modules, the target placeholder) in bold cyan, and groups in cyan. A
    key with a value keeps the terminal's color and its value takes its type's.
    """
    stripped = line.lstrip(" ")
    indent = line[: len(line) - len(stripped)]
    if not stripped:
        return line
    if stripped.startswith("#"):
        return indent + colored_comment(stripped, False)[0]
    key, separator, value = stripped.partition(":")
    if not separator:
        return line
    value = value.strip()
    # A key with no value opens a section; its depth picks the color.
    if not value:
        depth = len(indent) // 2
        section_color = (
            ANSI_BOLD + ANSI_BLUE if depth == 0 else ANSI_BOLD + ANSI_CYAN if depth == 1 else ANSI_CYAN
        )
        return indent + painted(key, section_color) + ":"
    key_color = ANSI_BOLD if not indent else ""
    return indent + (painted(key, key_color) if key_color else key) + ": " + colored_value(value)


# =============================================================================
# Settings list: printing
# =============================================================================


def comment_lines(text: str, indent: str) -> List[str]:
    """`text` as YAML comment lines at `indent`, wrapped to the comment width."""
    width = max(COMMENT_WIDTH - len(indent) - 2, 40)
    return [f"{indent}# {line}" for line in textwrap.wrap(text, width)]


def setting_note(setting: DeclaredSetting) -> str:
    """The comment above one key: its timing, its range and its description."""
    details = [setting.timing]
    if setting.minimum is not None and setting.maximum is not None:
        details.append(f"{setting.minimum} to {setting.maximum}")
    elif setting.minimum is not None:
        details.append(f"at least {setting.minimum}")
    elif setting.maximum is not None:
        details.append(f"at most {setting.maximum}")
    note = f"[{', '.join(details)}]"
    return f"{note} {setting.description}" if setting.description else note


def entry_lines(settings: List[DeclaredSetting], indent: str) -> List[str]:
    """The YAML lines of one entry's settings: the keys with no group first,
    then each group as a nested mapping, groups in the order they first
    appear."""
    groups: Dict[str, List[DeclaredSetting]] = {}
    for setting in settings:
        groups.setdefault(setting.group, []).append(setting)
    lines = []
    # The keys directly under the entry come before any group.
    for setting in groups.pop("", []):
        lines += comment_lines(setting_note(setting), indent)
        lines.append(f"{indent}{setting.key}: {setting.default}")
    for group, grouped in groups.items():
        lines.append(f"{indent}{group}:")
        for setting in grouped:
            lines += comment_lines(setting_note(setting), indent + "  ")
            lines.append(f"{indent}  {setting.key}: {setting.default}")
    return lines


def header_lines(sources: List[RustSource], facts: SettingFacts) -> List[str]:
    """The comment that opens the list: the settings file, its local override,
    the environment form and each timing, all as the code names and explains
    them."""
    settings_file = text_constant(sources, SETTINGS_FILE_CONSTANT)[0]
    local_file, local_file_item = text_constant(sources, LOCAL_SETTINGS_FILE_CONSTANT)
    local_file_description = documentation_summary(documentation_lines(item_preamble(local_file_item)))
    environment = find_method(sources, SETTING_SPEC_TYPE, ENVIRONMENT_VARIABLE_METHOD)
    environment_description = documentation_summary(documentation_lines(item_preamble(environment)))
    lines = comment_lines(
        f"Every setting {settings_file} accepts, with its default value, read from the "
        "declarations in this checkout.",
        "",
    )
    lines += comment_lines(f"{local_file}: {local_file_description}", "")
    lines += comment_lines(environment_description, "")
    for timing, description in facts.timing_descriptions.items():
        lines += comment_lines(f"[{timing}] {description}", "")
    return lines


def print_settings_list(root: Path, generator) -> int:
    """Prints every key `project_settings.yaml` accepts, with its default.

    The output is one YAML document: the project metadata, the entries the
    host declares, every module under `modules:`, and the top-level maps of
    named entries such as `targets:`.
    """
    sources = load_rust_sources(root)
    facts = read_setting_facts(sources)
    lines = header_lines(sources, facts)

    # The project metadata keys, with the descriptions their constant holds.
    metadata = find_unique_definition(sources, "const", METADATA_CONSTANT)
    lines.append("")
    lines += comment_lines(documentation_summary(documentation_lines(item_preamble(metadata))), "")
    initializer = const_initializer(metadata)
    for element in split_top_level(initializer[1:-1]):
        fields = parse_struct_literal(element)
        lines += comment_lines(string_value(fields["description"]), "")
        lines.append(f"{string_value(fields['key'])}: null")

    # The entries the host declares itself, such as `host:` and `engine:`.
    for entry, description, settings in read_schema_entries(sources, facts):
        lines.append("")
        lines += comment_lines(description, "")
        lines.append(f"{entry}:")
        lines += entry_lines(settings, "  ")

    # Every module, with what its settings struct and its manifest declare.
    module_entries, enabled_only_modules = read_module_entries(root, generator, sources, facts)
    lines.append("")
    lines.append(f"{MODULES_KEY}:")
    lines += comment_lines(
        f"Modules that declare only `{facts.enabled.key}`: {', '.join(sorted(enabled_only_modules))}.",
        "  ",
    )
    for module, description, settings in module_entries:
        lines += comment_lines(description, "  ")
        lines.append(f"  {module}:")
        lines += entry_lines(settings, "    ")

    lines += map_section_lines(sources)
    # Color is added only at the end, so the lines themselves stay plain YAML.
    if console_supports_color():
        lines = colored_lines(lines)
    print("\n".join(lines))
    return 0


def main() -> int:
    """Runs the project the command line names, or prints the settings list."""
    root = repository_root()
    try:
        project_path, flags = parse_arguments(sys.argv[1:])
        generator = load_generator(root)
        if flags["list_settings"]:
            return print_settings_list(root, generator)
        project_root = resolve_project(root, project_path)
        generator.INCLUDE_LOCAL_SETTINGS = flags["local_project_settings"]
        if flags["shipping"]:
            command = build_shipping_command(root, project_root, flags)
            working_directory = root
        else:
            command = build_host_command(generator, project_root, flags)
            working_directory = root / WORKSPACE_DIRECTORY
    except (ValueError, FileNotFoundError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 2

    environment = {"PROJECT_PATH": str(project_root)}
    if flags["print_command"]:
        print(describe_command(command, environment))
        return 0
    print("$ " + describe_command(command, environment), flush=True)
    launch_environment = dict(os.environ)
    launch_environment.update(environment)
    return subprocess.call(
        [str(part) for part in command],
        cwd=str(working_directory),
        env=launch_environment,
    )


if __name__ == "__main__":
    sys.exit(main())
