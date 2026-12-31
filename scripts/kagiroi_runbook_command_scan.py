#!/usr/bin/env python3
import sys

# Production execution must not import repository-local shadow modules or honor
# ambient Python configuration.  Imported unit APIs remain available so the
# fixture corpus can exercise the policy functions without spawning a child.
if __name__ == "__main__" and (
    sys.flags.isolated != 1
    or sys.flags.no_site != 1
):
    sys.stderr.write("runbook_scanner_requires_python_isolated_no_site\n")
    raise SystemExit(70)

import ast
from enum import Enum
import hashlib
import json
import os
import re
import shlex
import stat
import subprocess

shell_fence_languages = {
    "", "bash", "sh", "shell", "zsh", "console", "terminal",
    "powershell", "pwsh", "cmd",
}
fence_pattern = re.compile(r"^\s*(`{3,}|~{3,})\s*([^\s`]*)")
list_pattern = re.compile(r"^\s*(?:[-*+]\s+|\d+[.)]\s+)(.*)$")
inline_code_pattern = re.compile(r"(?<!`)`([^`\n]+)`(?!`)")
clause_separator_pattern = re.compile(r"&&|\|\||[;；|。]|(?<!\.)\.(?=\s|$)")
terminal_punctuation = " \t\r\n。.；;：:"
broker_commands = {
    "out/broker/bin/kagiroi-broker",
    "./out/broker/bin/kagiroi-broker",
}
# The only broker-free bootstrap besides the cargo/QEMU queries below: the
# exact per-checkout install of the kagiroi-broker standard entry
# (xtask/support/broker-entry.v1.json), and the parts of dev.py that make or
# read a checkout and start no build but that install.
broker_free_bootstrap_commands = {
    ("python3", "-I", "-S", "scripts/kagiroi_broker_install.py"),
    ("python3", "dev.py"),
    ("python3", "dev.py", "test"),
    ("python3", "dev.py", "setup"),
    ("python3", "dev.py", "setup", "--dev-cycle"),
    ("python3", "dev.py", "doctor"),
}
# dev.py starts the builds of these through the broker, in this class.
developer_entry_commands = {
    ("python3", "dev.py", "example"),
    ("python3", "dev.py", "pkg"),
    ("python3", "dev.py", "web"),
}
developer_entry_execution_class = "authority-free-local-diagnostic"
broker_execution_classes = {
    "authority-free-local-diagnostic",
    "descendant-contained",
    "qemu-guest-contained",
}
maximum_broker_timeout_seconds = 86_400
maximum_governed_document_bytes = 32 * 1024 * 1024
git_binary = "/usr/bin/git"
trusted_helper_digest_separator = "@sha256:"
dawn_fido_launch_sources = (
    "scripts/kagiroi_dawn_security_key.py",
    "scripts/kagiroi_dawn_record.py",
    "tools/dawn_fido_host/main.c",
    "tools/dawn_fido_host/report_policy.c",
    "tools/dawn_fido_host/report_policy.h",
)
dawn_fido_launch_sha256 = "a367aaa8751823c12ddb4a772f7389749f08b71b8dba150bd73e0f11ec19b6fa"

official_action_policy = {
    "actions/cache": {
        "refs": {
            "55cc8345863c7cc4c66a329aec7e433d2d1c52a9",
        },
        "inputs": {
            "path",
            "key",
            "restore-keys",
            "enableCrossOsArchive",
            "fail-on-cache-miss",
            "lookup-only",
            "save-always",
        },
    },
    "actions/checkout": {
        "refs": {
            "3d3c42e5aac5ba805825da76410c181273ba90b1",
        },
        "inputs": {
            "repository",
            "ref",
            "token",
            "ssh-key",
            "ssh-known-hosts",
            "ssh-strict",
            "ssh-user",
            "persist-credentials",
            "path",
            "clean",
            "filter",
            "sparse-checkout",
            "sparse-checkout-cone-mode",
            "fetch-depth",
            "fetch-tags",
            "show-progress",
            "lfs",
            "submodules",
            "set-safe-directory",
            "github-server-url",
        },
    },
    "actions/setup-node": {
        "refs": {
            "8fccf151e3ba8038c300f83b40c8fd1e94f9c5ce",
        },
        "inputs": {
            "always-auth",
            "node-version",
            "node-version-file",
            "architecture",
            "check-latest",
            "registry-url",
            "scope",
            "token",
            "cache",
            "cache-dependency-path",
            "mirror",
            "mirror-token",
        },
    },
    "actions/upload-artifact": {
        "refs": {
            "cf430e030ddbb5b0abf93d22962f4752f3646cd9",
        },
        "inputs": {
            "name",
            "path",
            "if-no-files-found",
            "retention-days",
            "compression-level",
            "overwrite",
            "include-hidden-files",
        },
    },
}
executable_action_input_names = {
    "args",
    "cmd",
    "code",
    "command",
    "entrypoint",
    "run",
    "script",
    "shell",
}


class DocumentKind(Enum):
    INSTRUCTION_MARKDOWN = "instruction_markdown"
    WORKFLOW = "workflow"
    PYTHON_HELPER = "python_helper"
    UNSUPPORTED_HELPER = "unsupported_helper"


class FrontMatterError(RuntimeError):
    def __init__(self, line_number, reason):
        super().__init__(f"{reason}:line={line_number}")
        self.line_number = line_number
        self.reason = reason


def metadata_identity(metadata):
    return (
        metadata.st_dev,
        metadata.st_ino,
        metadata.st_mode,
        metadata.st_uid,
        metadata.st_nlink,
        metadata.st_size,
        metadata.st_mtime_ns,
        metadata.st_ctime_ns,
    )


class SnapshotFile:
    __slots__ = ("path", "kind", "identity", "payload", "sha256", "text")

    def __init__(self, path, kind, metadata, payload):
        self.path = path
        self.kind = kind
        self.identity = metadata_identity(metadata)
        self.payload = payload
        self.sha256 = hashlib.sha256(payload).hexdigest()
        try:
            self.text = payload.decode("utf-8")
        except UnicodeDecodeError as error:
            raise RuntimeError(
                f"non_utf8_governed_document:{path}:{error.start}"
            ) from error

    def manifest(self, governed):
        (
            device,
            inode,
            mode,
            uid,
            link_count,
            size,
            modified,
            changed,
        ) = self.identity
        return {
            "path": self.path,
            "document_kind": self.kind.value,
            "governed": governed,
            "dev": device,
            "ino": inode,
            "mode": mode,
            "uid": uid,
            "nlink": link_count,
            "size": size,
            "mtime_ns": modified,
            "ctime_ns": changed,
            "sha256": self.sha256,
        }


def isolated_document_git(workspace):
    """Use the toolchain and disposable index of the sealed xtask document test."""
    git_dir = os.path.join(os.path.dirname(workspace), "tmp", "document.git")
    index = os.path.join(git_dir, "index")
    if (
        os.environ.get("KAGIROI_REQUIRED_TEST_SOURCE_VIEW") != "1"
        or os.path.basename(workspace) != "workspace"
        or os.path.lexists(os.path.join(workspace, ".git"))
        or os.environ.get("GIT_WORK_TREE") != workspace
        or os.environ.get("GIT_DIR") != git_dir
        or os.path.realpath(index) != index
        or os.path.lexists(os.path.join(git_dir, "objects", "info", "alternates"))
    ):
        raise RuntimeError("snapshot_document_index_invalid")
    entry = os.stat(index, follow_symlinks=False)
    if not stat.S_ISREG(entry.st_mode) or entry.st_nlink != 1 or entry.st_uid != os.geteuid():
        raise RuntimeError("snapshot_document_index_invalid")

    # CargoSandbox selects the Apple developer tools before confinement.
    # The system Git shim would rediscover them via a forbidden system setting.
    developer = os.environ.get("DEVELOPER_DIR", "")
    tools = os.path.join(developer, "usr", "bin")
    git = os.path.join(tools, "git")
    if (
        not os.path.isabs(developer)
        or sys.executable != os.path.join(tools, "python3")
        or os.path.realpath(git) != git
    ):
        raise RuntimeError("snapshot_document_tools_invalid")
    binary = os.stat(git, follow_symlinks=False)
    if not stat.S_ISREG(binary.st_mode) or binary.st_uid != 0 or binary.st_mode & 0o022:
        raise RuntimeError("snapshot_document_tools_invalid")
    return git, git_dir, metadata_identity(entry)


class RunbookCommandGovernanceSnapshotV2:
    """One descriptor-anchored, in-memory generation of governed documents."""

    schema = "kagiroi.runbook_command_governance_snapshot.v2"

    def __init__(self, *, isolated_document=False):
        nofollow = getattr(os, "O_NOFOLLOW", 0)
        directory = getattr(os, "O_DIRECTORY", 0)
        cloexec = getattr(os, "O_CLOEXEC", 0)
        if (
            os.name != "posix"
            or not nofollow
            or not directory
            or os.open not in os.supports_dir_fd
            or os.stat not in os.supports_dir_fd
            or os.stat not in os.supports_follow_symlinks
            or os.listdir not in os.supports_fd
        ):
            raise RuntimeError("snapshot_descriptor_api_unavailable")
        self._nofollow = nofollow
        self._directory = directory
        self._cloexec = cloexec
        self.repo_path = os.path.realpath(".")
        self.document_git = isolated_document_git(self.repo_path) if isolated_document else None
        self.git_binary = self.document_git[0] if self.document_git else git_binary
        self.root_descriptor = os.open(
            ".",
            os.O_RDONLY | directory | nofollow | cloexec,
        )
        root = os.fstat(self.root_descriptor)
        root_path = os.stat(self.repo_path, follow_symlinks=False)
        if (
            not stat.S_ISDIR(root.st_mode)
            or not stat.S_ISDIR(root_path.st_mode)
            or metadata_identity(root) != metadata_identity(root_path)
        ):
            self.close()
            raise RuntimeError("snapshot_repository_root_identity_invalid")
        self.root_identity = metadata_identity(root)
        self.files = {}
        self.document_paths = set()
        self.directory_records = {}
        self.missing_roots = set()
        self.tracked_agents = ()
        self.git_identity = None
        self.git_sha256 = None
        self._built = False
        self._revalidated = False

    def close(self):
        descriptor = getattr(self, "root_descriptor", None)
        if descriptor is not None:
            os.close(descriptor)
            self.root_descriptor = None

    def __enter__(self):
        return self

    def __exit__(self, _error_type, _error, _traceback):
        self.close()

    def _open_directory(self, path):
        if path in {"", "."}:
            return os.dup(self.root_descriptor)
        normalized, components = lexically_confined_path(path, "snapshot_directory")
        descriptor = os.dup(self.root_descriptor)
        try:
            for component in components:
                child = os.open(
                    component,
                    os.O_RDONLY
                    | self._directory
                    | self._nofollow
                    | self._cloexec,
                    dir_fd=descriptor,
                )
                os.close(descriptor)
                descriptor = child
                metadata = os.fstat(descriptor)
                if not stat.S_ISDIR(metadata.st_mode):
                    raise RuntimeError(
                        f"snapshot_nondirectory_component:{normalized}"
                    )
            return descriptor
        except BaseException:
            os.close(descriptor)
            raise

    def _open_parent(self, path):
        normalized, components = lexically_confined_path(path, "snapshot_file")
        parent = "/".join(components[:-1])
        return normalized.replace(os.sep, "/"), self._open_directory(parent), components[-1]

    def _directory_membership(self, descriptor, path):
        before = os.fstat(descriptor)
        if not stat.S_ISDIR(before.st_mode):
            raise RuntimeError(f"snapshot_nondirectory:{path}")
        members = []
        names = sorted(os.listdir(descriptor))
        if len(names) != len(set(names)):
            raise RuntimeError(f"snapshot_duplicate_directory_entry:{path}")
        for name in names:
            if not name or name in {".", ".."} or "/" in name or "\0" in name:
                raise RuntimeError(f"snapshot_invalid_directory_entry:{path}")
            member = os.stat(name, dir_fd=descriptor, follow_symlinks=False)
            members.append((name,) + metadata_identity(member))
        after = os.fstat(descriptor)
        if metadata_identity(before) != metadata_identity(after):
            raise RuntimeError(f"snapshot_unstable_directory:{path}")
        return metadata_identity(before), tuple(members)

    def _record_directory(self, descriptor, path):
        identity, members = self._directory_membership(descriptor, path)
        existing = self.directory_records.get(path)
        record = (identity, members)
        if existing is not None and existing != record:
            raise RuntimeError(f"snapshot_directory_generation_conflict:{path}")
        self.directory_records[path] = record
        return members

    def _read_file(self, path, kind):
        existing = self.files.get(path)
        if existing is not None:
            return existing
        normalized, parent, name = self._open_parent(path)
        chunks = []
        try:
            descriptor = os.open(
                name,
                os.O_RDONLY | self._nofollow | self._cloexec,
                dir_fd=parent,
            )
            try:
                before = os.fstat(descriptor)
                if not stat.S_ISREG(before.st_mode):
                    raise RuntimeError(f"snapshot_nonregular_file:{normalized}")
                if before.st_nlink != 1:
                    raise RuntimeError(f"snapshot_hardlinked_file:{normalized}")
                if before.st_uid != os.geteuid():
                    raise RuntimeError(f"snapshot_foreign_owner_file:{normalized}")
                if before.st_size > maximum_governed_document_bytes:
                    raise RuntimeError(f"snapshot_oversized_file:{normalized}")
                while True:
                    chunk = os.read(descriptor, 1024 * 1024)
                    if not chunk:
                        break
                    chunks.append(chunk)
                after = os.fstat(descriptor)
                path_after = os.stat(name, dir_fd=parent, follow_symlinks=False)
                if (
                    metadata_identity(before) != metadata_identity(after)
                    or metadata_identity(before) != metadata_identity(path_after)
                ):
                    raise RuntimeError(f"snapshot_unstable_file:{normalized}")
            finally:
                os.close(descriptor)
        finally:
            os.close(parent)
        payload = b"".join(chunks)
        if len(payload) != before.st_size:
            raise RuntimeError(f"snapshot_short_read:{normalized}")
        record = SnapshotFile(normalized, kind, before, payload)
        self.files[normalized] = record
        return record

    def _walk_tree(self, root, file_callback):
        try:
            descriptor = self._open_directory(root)
        except FileNotFoundError:
            self.missing_roots.add(root)
            return

        def walk(opened, relative):
            try:
                members = self._record_directory(opened, relative)
                for member in members:
                    name = member[0]
                    mode = member[3]
                    path = f"{relative}/{name}"
                    if stat.S_ISLNK(mode):
                        raise RuntimeError(f"snapshot_symlinked_tree_entry:{path}")
                    if stat.S_ISDIR(mode):
                        child = os.open(
                            name,
                            os.O_RDONLY
                            | self._directory
                            | self._nofollow
                            | self._cloexec,
                            dir_fd=opened,
                        )
                        walk(child, path)
                    elif stat.S_ISREG(mode):
                        file_callback(path)
                    else:
                        raise RuntimeError(f"snapshot_special_tree_entry:{path}")
            finally:
                os.close(opened)

        walk(descriptor, root)

    def _system_git_identity(self):
        descriptor = os.open(
            self.git_binary,
            os.O_RDONLY | self._nofollow | self._cloexec,
        )
        chunks = []
        try:
            before = os.fstat(descriptor)
            if not stat.S_ISREG(before.st_mode):
                raise RuntimeError("snapshot_git_binary_identity_invalid")
            while True:
                chunk = os.read(descriptor, 1024 * 1024)
                if not chunk:
                    break
                chunks.append(chunk)
            after = os.fstat(descriptor)
        finally:
            os.close(descriptor)
        path_after = os.stat(self.git_binary, follow_symlinks=False)
        if (
            metadata_identity(before) != metadata_identity(after)
            or metadata_identity(before) != metadata_identity(path_after)
        ):
            raise RuntimeError("snapshot_git_binary_unstable")
        return metadata_identity(before), hashlib.sha256(b"".join(chunks)).hexdigest()

    def _tracked_agent_paths(self):
        environment = {
            "GIT_ATTR_NOSYSTEM": "1",
            "GIT_CONFIG_GLOBAL": "/dev/null",
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_CONFIG_SYSTEM": "/dev/null",
            "GIT_OPTIONAL_LOCKS": "0",
            "HOME": "/dev/null",
            "LANG": "C",
            "LC_ALL": "C",
            "PATH": "/usr/bin:/bin",
            "XDG_CONFIG_HOME": "/dev/null",
        }
        if self.document_git:
            if isolated_document_git(self.repo_path) != self.document_git:
                raise RuntimeError("snapshot_document_index_changed")
            environment["GIT_DIR"] = self.document_git[1]
            environment["GIT_WORK_TREE"] = self.repo_path
        result = subprocess.run(
            [
                self.git_binary,
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.untrackedCache=false",
                "ls-files",
                "-z",
                "--cached",
                "--",
                "AGENTS.md",
                ":(glob)**/AGENTS.md",
            ],
            cwd=self.repo_path,
            env=environment,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            check=False,
            close_fds=True,
            timeout=30,
        )
        if result.returncode != 0:
            detail = result.stderr.decode("utf-8", errors="replace").strip()
            raise RuntimeError(f"snapshot_git_ls_files_failed:{detail[:512]}")
        try:
            decoded = result.stdout.decode("utf-8")
        except UnicodeDecodeError as error:
            raise RuntimeError("snapshot_git_non_utf8_path") from error
        paths = []
        seen = set()
        for path in decoded.split("\0"):
            if not path:
                continue
            normalized, _ = lexically_confined_path(path, "tracked_agents")
            normalized = normalized.replace(os.sep, "/")
            if not normalized.endswith("/AGENTS.md") and normalized != "AGENTS.md":
                raise RuntimeError(f"snapshot_git_unexpected_path:{normalized}")
            if normalized in seen:
                raise RuntimeError(f"snapshot_git_duplicate_path:{normalized}")
            seen.add(normalized)
            paths.append(normalized)
        return tuple(sorted(paths))

    def build(self):
        if self._built:
            raise RuntimeError("snapshot_build_reused")
        self.git_identity, self.git_sha256 = self._system_git_identity()
        self.tracked_agents = self._tracked_agent_paths()

        for path in self.tracked_agents:
            self._read_file(path, DocumentKind.INSTRUCTION_MARKDOWN)
            self.document_paths.add(path)

        try:
            workflows = self._open_directory(".github/workflows")
        except FileNotFoundError:
            self.missing_roots.add(".github/workflows")
        else:
            try:
                for member in self._record_directory(
                    workflows,
                    ".github/workflows",
                ):
                    name = member[0]
                    mode = member[3]
                    path = f".github/workflows/{name}"
                    if stat.S_ISLNK(mode):
                        raise RuntimeError(f"snapshot_symlinked_workflow:{path}")
                    if stat.S_ISREG(mode) and os.path.splitext(name)[1] in {
                        ".yml",
                        ".yaml",
                    }:
                        self._read_file(path, DocumentKind.WORKFLOW)
                        self.document_paths.add(path)
                    elif not (stat.S_ISREG(mode) or stat.S_ISDIR(mode)):
                        raise RuntimeError(f"snapshot_special_workflow_entry:{path}")
            finally:
                os.close(workflows)

        def helper(path):
            kind = document_kind_for_path(path)
            self._read_file(path, kind)
            self.document_paths.add(path)

        self._walk_tree(".github/scripts", helper)

        def docs_markdown(path):
            if not path.endswith(".md"):
                return
            record = self._read_file(path, DocumentKind.INSTRUCTION_MARKDOWN)
            metadata, _ = strict_frontmatter_metadata(record.text)
            if metadata.get("type") == "runbook" and metadata.get("status") == "active":
                self.document_paths.add(path)

        self._walk_tree("docs", docs_markdown)
        if any(dawn_fido_launch_sources[0] in self.files[path].text for path in self.document_paths):
            digest = hashlib.sha256()
            for path in dawn_fido_launch_sources:
                record = self._read_file(path, DocumentKind.UNSUPPORTED_HELPER)
                digest.update(bytes.fromhex(record.sha256))
            if digest.hexdigest() != dawn_fido_launch_sha256:
                raise RuntimeError("snapshot_dawn_fido_launcher_inputs_digest_mismatch")
        self._built = True
        return self

    def helper_identities(self):
        identities = set()
        for path in self.document_paths:
            record = self.files[path]
            if record.kind == DocumentKind.PYTHON_HELPER:
                identities.add(
                    f"{path}{trusted_helper_digest_separator}{record.sha256}"
                )
        return frozenset(identities)

    def revalidate(self):
        if not self._built:
            raise RuntimeError("snapshot_not_built")
        root = os.fstat(self.root_descriptor)
        root_path = os.stat(self.repo_path, follow_symlinks=False)
        if (
            metadata_identity(root) != self.root_identity
            or metadata_identity(root_path) != self.root_identity
        ):
            raise RuntimeError("snapshot_repository_root_changed")
        git_path = os.stat(self.git_binary, follow_symlinks=False)
        if metadata_identity(git_path) != self.git_identity:
            raise RuntimeError("snapshot_git_binary_changed")
        if self._tracked_agent_paths() != self.tracked_agents:
            raise RuntimeError("snapshot_tracked_agent_membership_changed")
        for path in sorted(self.missing_roots):
            try:
                descriptor = self._open_directory(path)
            except FileNotFoundError:
                continue
            else:
                os.close(descriptor)
                raise RuntimeError(f"snapshot_missing_root_appeared:{path}")
        for path, expected in sorted(self.directory_records.items()):
            descriptor = self._open_directory(path)
            try:
                current = self._directory_membership(descriptor, path)
            finally:
                os.close(descriptor)
            if current != expected:
                raise RuntimeError(f"snapshot_directory_membership_changed:{path}")
        for path, record in sorted(self.files.items()):
            _, parent, name = self._open_parent(path)
            try:
                descriptor = os.open(
                    name,
                    os.O_RDONLY | self._nofollow | self._cloexec,
                    dir_fd=parent,
                )
                try:
                    current = os.fstat(descriptor)
                finally:
                    os.close(descriptor)
                path_current = os.stat(name, dir_fd=parent, follow_symlinks=False)
            finally:
                os.close(parent)
            if (
                metadata_identity(current) != record.identity
                or metadata_identity(path_current) != record.identity
            ):
                raise RuntimeError(f"snapshot_file_identity_changed:{path}")
        self._revalidated = True

    def manifest(self, violations, trusted_helper_identities=frozenset()):
        if not self._revalidated:
            raise RuntimeError("snapshot_manifest_requires_revalidation")
        directory_manifests = []
        for path, (identity, members) in sorted(self.directory_records.items()):
            encoded_members = json.dumps(
                members,
                ensure_ascii=False,
                separators=(",", ":"),
            ).encode("utf-8")
            (
                device,
                inode,
                mode,
                uid,
                link_count,
                size,
                modified,
                changed,
            ) = identity
            directory_manifests.append(
                {
                    "path": path,
                    "dev": device,
                    "ino": inode,
                    "mode": mode,
                    "uid": uid,
                    "nlink": link_count,
                    "size": size,
                    "mtime_ns": modified,
                    "ctime_ns": changed,
                    "membership_sha256": hashlib.sha256(
                        encoded_members
                    ).hexdigest(),
                    "member_count": len(members),
                }
            )
        payload = {
            "schema": self.schema,
            "acceptance_eligible": False,
            "release_proof": False,
            "role": "authority_free_local_diagnostic",
            "revalidated": True,
            "root": dict(zip(
                (
                    "dev",
                    "ino",
                    "mode",
                    "uid",
                    "nlink",
                    "size",
                    "mtime_ns",
                    "ctime_ns",
                ),
                self.root_identity,
            )),
            "git": {
                "path": self.git_binary,
                **dict(zip(
                    (
                        "dev",
                        "ino",
                        "mode",
                        "uid",
                        "nlink",
                        "size",
                        "mtime_ns",
                        "ctime_ns",
                    ),
                    self.git_identity,
                )),
                "sha256": self.git_sha256,
            },
            "tracked_agents": list(self.tracked_agents),
            "missing_roots": sorted(self.missing_roots),
            "directories": directory_manifests,
            "files": [
                record.manifest(path in self.document_paths)
                for path, record in sorted(self.files.items())
            ],
            "helper_identities": sorted(self.helper_identities()),
            "trusted_helper_identities": sorted(trusted_helper_identities),
            "violations": [
                {
                    "path": path,
                    "line": line_number,
                    "detail": detail,
                }
                for path, line_number, detail in violations
            ],
            "complete": True,
        }
        canonical = json.dumps(
            payload,
            ensure_ascii=False,
            sort_keys=True,
            separators=(",", ":"),
        ).encode("utf-8")
        return {
            **payload,
            "snapshot_payload_sha256": hashlib.sha256(canonical).hexdigest(),
        }


def document_kind_for_path(path):
    raw = str(path).replace("\\", "/")
    if os.path.isabs(path) or ".." in raw.split("/"):
        raise RuntimeError(f"document_kind_path_escape:{path}")
    normalized = os.path.normpath(path).replace(os.sep, "/")
    if normalized.startswith("./"):
        normalized = normalized[2:]
    if normalized.startswith(".github/workflows/"):
        parent, name = normalized.rsplit("/", 1)
        if parent == ".github/workflows" and os.path.splitext(name)[1] in {".yml", ".yaml"}:
            return DocumentKind.WORKFLOW
        return DocumentKind.INSTRUCTION_MARKDOWN
    if normalized.startswith(".github/scripts/"):
        if normalized.endswith(".py"):
            return DocumentKind.PYTHON_HELPER
        return DocumentKind.UNSUPPORTED_HELPER
    return DocumentKind.INSTRUCTION_MARKDOWN


def unsafe_control_lines(source):
    violations = set()
    line_number = 1
    for character in source:
        codepoint = ord(character)
        if (codepoint < 0x20 and character != "\n") or codepoint in {0x85, 0x2028, 0x2029}:
            violations.add(line_number)
        if character == "\n":
            line_number += 1
    return violations


def lexically_confined_path(path, kind):
    normalized = os.path.normpath(os.fspath(path))
    components = normalized.split(os.sep)
    if (
        os.path.isabs(normalized)
        or normalized in {"", ".", ".."}
        or normalized.startswith(".." + os.sep)
        or any(component in {"", ".", ".."} for component in components)
    ):
        raise RuntimeError(f"{kind}_path_escape:{path}")
    return normalized, components


def strip_yaml_comment(value):
    quote = None
    escaped = False
    for index, character in enumerate(value):
        if quote is not None:
            if quote == '"' and character == "\\" and not escaped:
                escaped = True
                continue
            if character == quote and not escaped:
                quote = None
            escaped = False
            continue
        if character in "'\"":
            quote = character
        elif character == "#" and (index == 0 or value[index - 1].isspace()):
            return value[:index].rstrip()
    return value.strip()

def strict_frontmatter_metadata(markdown):
    lines = markdown.splitlines()
    if not lines or lines[0] != "---":
        return {}, 0
    metadata = {}
    contexts = [
        {
            "indent": 0,
            "kind": "mapping",
            "seen": set(),
            "pending": False,
            "pending_kind": None,
            "pending_seen": set(),
            "child_pending": False,
        }
    ]

    def reject(line_number, reason):
        raise FrontMatterError(line_number, reason)

    def checked_key(key, line_number):
        if re.fullmatch(r"[A-Za-z_][A-Za-z0-9_.-]*", key or "") is None:
            reject(line_number, "frontmatter_invalid_mapping_key")

    def checked_scalar(raw_value, line_number, required_scalar=False):
        stripped = strip_yaml_comment(raw_value).strip()
        if stripped in {"[]", "{}"}:
            if required_scalar:
                reject(
                    line_number,
                    "frontmatter_required_scalar_is_collection",
                )
            return [] if stripped == "[]" else {}
        value = decode_strict_yaml_scalar(raw_value)
        if value is None:
            reject(line_number, "frontmatter_invalid_scalar")
        return value

    for line_number, line in enumerate(lines[1:], 2):
        if line == "---":
            return metadata, line_number
        if "\t" in line:
            raise FrontMatterError(line_number, "frontmatter_tab_rejected")
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        if yaml_forbidden_node_property(line):
            raise FrontMatterError(
                line_number,
                "frontmatter_node_property_rejected",
            )
        indentation = leading_spaces(line)
        if indentation % 2:
            reject(line_number, "frontmatter_noncanonical_indentation")
        content = line[indentation:]

        while indentation < contexts[-1]["indent"]:
            contexts.pop()
        while indentation > contexts[-1]["indent"]:
            parent = contexts[-1]
            if (
                not parent["pending"]
                or indentation < parent["indent"] + 2
            ):
                reject(line_number, "frontmatter_orphan_nested_value")
            child_indent = parent["indent"] + 2
            child_kind = parent["pending_kind"]
            if child_kind is None:
                child_kind = "sequence" if content.startswith("- ") else "mapping"
            child = {
                "indent": child_indent,
                "kind": child_kind,
                "seen": set(parent["pending_seen"]),
                "pending": parent["child_pending"],
                "pending_kind": None,
                "pending_seen": set(),
                "child_pending": False,
            }
            parent["pending"] = False
            parent["pending_kind"] = None
            parent["pending_seen"] = set()
            parent["child_pending"] = False
            contexts.append(child)
        if indentation != contexts[-1]["indent"]:
            reject(line_number, "frontmatter_noncanonical_indentation")

        context = contexts[-1]
        context["pending"] = False
        context["pending_kind"] = None
        context["pending_seen"] = set()
        context["child_pending"] = False
        if context["kind"] == "mapping":
            entry = parse_yaml_mapping_entry(content)
            if entry is None or entry[0]:
                reject(line_number, "frontmatter_malformed_mapping")
            _, _raw_key, key, raw_value = entry
            checked_key(key, line_number)
            if key in context["seen"]:
                reject(line_number, "frontmatter_duplicate_mapping_key")
            context["seen"].add(key)
            stripped_value = strip_yaml_comment(raw_value).strip()
            if not stripped_value:
                if indentation == 0 and key in {"type", "status"}:
                    reject(line_number, "frontmatter_required_scalar_missing")
                context["pending"] = True
                if indentation == 0:
                    metadata[key] = None
            else:
                value = checked_scalar(
                    raw_value,
                    line_number,
                    indentation == 0 and key in {"type", "status"},
                )
                if indentation == 0:
                    metadata[key] = value
            continue

        if not content.startswith("- "):
            reject(line_number, "frontmatter_malformed_sequence")
        item = content[2:].strip()
        if not item:
            reject(line_number, "frontmatter_empty_sequence_item")
        if item[0] in "[{&*!|>":
            reject(line_number, "frontmatter_complex_sequence_rejected")
        entry = parse_yaml_mapping_entry(content)
        mapping_item = (
            entry is not None
            and entry[0]
            and re.match(
                r"""^(?:[A-Za-z_][A-Za-z0-9_.-]*|'(?:[^']|'')+'|"(?:[^"\\]|\\.)+"):(?:\s|$)""",
                item,
            )
            is not None
        )
        if mapping_item:
            _, _raw_key, key, raw_value = entry
            checked_key(key, line_number)
            stripped_value = strip_yaml_comment(raw_value).strip()
            if stripped_value:
                checked_scalar(raw_value, line_number)
            context["pending"] = True
            context["pending_kind"] = "mapping"
            context["pending_seen"] = {key}
            context["child_pending"] = not stripped_value
        else:
            checked_scalar(item, line_number)
    raise FrontMatterError(
        max(1, len(lines)),
        "frontmatter_unterminated",
    )


def front_matter_end(markdown):
    _, end = strict_frontmatter_metadata(markdown)
    return end

def strip_markdown_container(value):
    value = value.lstrip()
    match = list_pattern.match(value)
    if match:
        value = match.group(1).lstrip()
    if value.startswith("[") and len(value) >= 3 and value[2:3] == "]" and value[1:2] in {" ", "x", "X"}:
        value = value[3:].lstrip()
    return value

def unwrap_standalone_code(value):
    value = value.strip().rstrip(terminal_punctuation)
    if len(value) >= 2 and value.startswith("`") and value.endswith("`"):
        inner = value[1:-1]
        if "`" not in inner:
            return inner.strip()
    return value

def take_token(value):
    match = re.match(r"^(\S+)(?:\s+(.*))?$", value.strip(), re.DOTALL)
    if not match:
        return "", ""
    return match.group(1), (match.group(2) or "").lstrip()

def option_takes_argument(launcher, option):
    launcher = command_basename(launcher) or ""
    return option in {
        "sudo": {"-u", "--user", "-g", "--group"},
        "env": {"-u", "--unset", "-C", "--chdir", "-S", "--split-string"},
        "time": {"-f", "--format", "-o", "--output"},
        "xcrun": {"--sdk", "--toolchain"},
        "timeout": {"-k", "--kill-after", "-s", "--signal"},
        "nice": {"-n", "--adjustment"},
        "stdbuf": {"-i", "--input", "-o", "--output", "-e", "--error"},
    }.get(launcher, set())

def strip_option_launcher(value, launcher):
    token, rest = take_token(value)
    launcher_name = command_basename(launcher)
    if command_basename(token) != launcher_name:
        return None
    while rest:
        if launcher_name == "env":
            if rest.startswith("-S "):
                return unwrap_command_string(rest[3:])
            if rest.startswith("--split-string="):
                return unwrap_command_string(rest[len("--split-string="):])
            if rest.startswith("--split-string "):
                return unwrap_command_string(rest[len("--split-string "):])
        option, tail = take_token(rest)
        if option == "--":
            if launcher_name == "timeout":
                _, tail = take_token(tail)
            return tail
        if not option.startswith("-"):
            if launcher_name == "timeout":
                _, tail = take_token(rest)
                return tail
            return rest
        if option_takes_argument(launcher, option):
            _, tail = take_token(tail)
        rest = tail
    return ""

def leading_assignment_rest(value):
    value = value.lstrip()
    if "=" not in value:
        return None
    name, rhs = value.split("=", 1)
    if not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", name):
        return None
    if rhs.startswith(("'", '"')):
        quote = rhs[0]
        escaped = False
        for index, character in enumerate(rhs[1:], 1):
            if character == quote and not escaped:
                tail = rhs[index + 1:]
                if not tail or tail[0].isspace():
                    return tail.lstrip()
                return None
            if character == "\\" and not escaped:
                escaped = True
            else:
                escaped = False
        return None
    match = re.search(r"\s", rhs)
    return rhs[match.start():].lstrip() if match else None

def command_head(value):
    value = unwrap_standalone_code(strip_markdown_container(value))
    function_match = re.match(r"^(?:function\s+)?[A-Za-z_][A-Za-z0-9_]*\s*\(\s*\)\s*\{\s*(.*)$", value)
    if function_match:
        value = function_match.group(1)
    changed = True
    while changed:
        changed = False
        if value.startswith("!") and (len(value) == 1 or value[1].isspace()):
            value = value[1:].lstrip()
            changed = True
        if value.startswith(("(", "{")):
            value = value[1:].lstrip()
            changed = True
        for control in ("if ", "while ", "until ", "then ", "do "):
            if value.startswith(control):
                value = value[len(control):].lstrip()
                changed = True
                break
    lowered = value.lower()
    for prefix in ("run ", "run: ", "execute ", "execute: ", "invoke ", "invoke: "):
        if lowered.startswith(prefix):
            value = value[len(prefix):].lstrip()
            break
    for prefix in ("実行: ", "実行：", "起動: ", "起動："):
        if value.startswith(prefix):
            value = value[len(prefix):].lstrip()
            break
    if value.startswith(("$ ", "% ")):
        value = value[2:].lstrip()
    changed = True
    while changed:
        changed = False
        for prefix in ("exec ", "command "):
            if value.startswith(prefix):
                value = value[len(prefix):].lstrip()
                changed = True
                break
        if changed:
            continue
        for launcher in (
            "sudo", "arch", "env", "time", "xcrun", "timeout", "nohup", "nice", "stdbuf",
        ):
            rest = strip_option_launcher(value, launcher)
            if rest is not None and rest:
                value = rest
                changed = True
                break
        if changed:
            continue
        rest = leading_assignment_rest(value)
        if rest:
            value = rest
            changed = True
    return value

def unwrap_command_string(value):
    value = value.strip()
    if len(value) >= 2 and value[0] == value[-1] and value[0] in "'\"":
        return value[1:-1].strip()
    return value

def wrapper_launcher_target(value):
    token, rest = take_token(value)
    launcher = (command_basename(token) or "").lower()
    if launcher in {"bash", "sh", "zsh"}:
        while rest:
            option, tail = take_token(rest)
            if option == "--":
                return tail
            if option.startswith("-"):
                if "c" in option[1:]:
                    return unwrap_command_string(tail)
                rest = tail
                continue
            return rest
    if launcher == "cmd":
        while rest:
            option, tail = take_token(rest)
            if option.lower() in {"/c", "/k"}:
                return unwrap_command_string(tail)
            if option.startswith("/"):
                rest = tail
                continue
            break
    if launcher in {"pwsh", "powershell"}:
        argument_options = {"-executionpolicy", "-inputformat", "-outputformat", "-windowstyle"}
        while rest:
            option, tail = take_token(rest)
            lowered = option.lower()
            if lowered in {"-command", "-c"}:
                return unwrap_command_string(tail)
            if lowered in argument_options:
                _, rest = take_token(tail)
                continue
            if option.startswith("-"):
                rest = tail
                continue
            break
    return value

def is_broker_command(value, required_execution_class=None):
    target = wrapper_launcher_target(value)
    quoted_workflow_inputs = {
        "github.event.inputs.artifact_dir",
        "github.event.inputs.klog_input",
        "github.event.inputs.perf_live_evidence",
        "github.event.inputs.reliability_evidence",
    }
    expression_matches = list(re.finditer(r"\$\{\{(.*?)\}\}", target))
    for match in expression_matches:
        expression = match.group(1).strip()
        if expression == "matrix.lane":
            continue
        if (
            expression not in quoted_workflow_inputs
            or match.start() == 0
            or match.end() >= len(target)
            or target[match.start() - 1] != '"'
            or target[match.end()] != '"'
        ):
            return False
    target = re.sub(
        r"\$\{\{\s*((?:matrix\.lane)|(?:github\.event\.inputs\."
        r"(?:artifact_dir|klog_input|perf_live_evidence|reliability_evidence)))\s*\}\}",
        lambda match: f"gha-{match.group(1).replace('.', '-')}",
        target,
    )
    if "${{" in target or "}}" in target:
        return False
    try:
        tokens = shlex.split(target, posix=True)
    except ValueError:
        return False
    if tuple(tokens) in developer_entry_commands:
        return required_execution_class in (None, developer_entry_execution_class)
    if not tokens or tokens[0] not in broker_commands:
        return False
    if tokens[1:] in (["--help"], ["-h"], ["--check-instructions"], ["--print-source-generation"]):
        return True

    value_options = {
        "--artifact-dir",
        "--broker-wait-secs",
        "--capture-stdout",
        "--display",
        "--execution-class",
        "--hostfwd-udp",
        "--remote-ops-port",
        "--scope",
        "--timeout-secs",
        "--web-port",
    }
    values = {}
    wrapped_command = None
    index = 1
    while index < len(tokens):
        token = tokens[index]
        if token == "--":
            wrapped_command = tokens[index + 1:]
            break
        if token not in value_options or token in values:
            return False
        if index + 1 >= len(tokens):
            return False
        option_value = tokens[index + 1]
        if not option_value or option_value == "--" or option_value.startswith("--"):
            return False
        values[token] = option_value
        index += 2

    if wrapped_command is None or not wrapped_command or wrapped_command[0] == "--":
        return False
    if set(("--scope", "--execution-class")) - values.keys():
        return False
    scope = values["--scope"]
    if (
        re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._/-]{0,127}", scope) is None
        or any(component in {"", ".", ".."} for component in scope.split("/"))
    ):
        return False
    execution_class = values["--execution-class"]
    if execution_class not in broker_execution_classes:
        return False
    if (
        required_execution_class is not None
        and execution_class != required_execution_class
    ):
        return False
    timeout = values.get("--timeout-secs")
    if required_execution_class is not None and timeout is None:
        return False
    for numeric_option in ("--timeout-secs", "--broker-wait-secs"):
        numeric = values.get(numeric_option)
        if numeric is not None and (
            re.fullmatch(r"[1-9][0-9]*", numeric) is None
            or int(numeric) > maximum_broker_timeout_seconds
        ):
            return False
    for port_option in ("--remote-ops-port", "--hostfwd-udp", "--web-port"):
        port = values.get(port_option)
        if port is not None and (
            re.fullmatch(r"[1-9][0-9]*", port) is None
            or int(port) > 65_535
        ):
            return False
    display = values.get("--display")
    if display is not None and re.fullmatch(r"(?:0|[1-9][0-9]*)", display) is None:
        return False
    return True

def command_basename(token):
    token = token.strip("'\"").replace("\\", "/")
    if "`" in token:
        return None
    basename = token.rsplit("/", 1)[-1]
    if basename.lower().endswith(".exe"):
        return basename[:-4].lower()
    return basename

def windows_wrapper(value):
    token, _ = take_token(value)
    return (command_basename(token) or "").lower() in {"cmd", "pwsh", "powershell"}


def shell_command_tokens(value, windows_context=False):
    try:
        return shlex.split(value, posix=not windows_context)
    except ValueError:
        return None


def normalized_helper_path(candidate):
    candidate = candidate.replace("\\", "/")
    if candidate.startswith("./"):
        candidate = candidate[2:]
    components = candidate.split("/")
    if (
        not candidate
        or candidate.startswith("/")
        or re.match(r"^[A-Za-z]:", candidate)
        or any(component in {"", ".", ".."} for component in components)
    ):
        return None
    normalized = os.path.normpath(candidate).replace(os.sep, "/")
    if normalized != candidate:
        return None
    return normalized


def trusted_helper_identity_present(candidate, trusted_helper_paths):
    prefix = f"{candidate}{trusted_helper_digest_separator}"
    matches = [
        identity
        for identity in trusted_helper_paths
        if isinstance(identity, str) and identity.startswith(prefix)
    ]
    return (
        len(matches) == 1
        and re.fullmatch(
            re.escape(prefix) + r"[0-9a-f]{64}",
            matches[0],
        )
        is not None
    )


def trusted_helper_candidate_allowed(candidate, trusted_helper_paths):
    return (
        candidate.startswith(".github/scripts/")
        and trusted_helper_identity_present(candidate, trusted_helper_paths)
    )


def local_helper_or_dynamic_launcher(tokens, trusted_helper_paths=frozenset()):
    if not tokens:
        return False
    program = (command_basename(tokens[0]) or "").lower()
    if (
        tokens[0].startswith(("$", "${"))
        or "$" in tokens[0]
    ):
        return True
    if program in {"source", ".", "exec", "command"}:
        return True
    if program in {
        "builtin",
        "chroot",
        "cmake",
        "coproc",
        "find",
        "just",
        "lua",
        "make",
        "ninja",
        "parallel",
        "perl",
        "php",
        "ruby",
        "setsid",
        "ssh",
        "su",
        "xargs",
    }:
        return True
    if program in {"awk", "gawk"}:
        return not (
            len(tokens) == 2
            and tokens[1] in {"{print $1}", "{print $2}"}
        )
    if program in {"python", "python3"}:
        index = 1
        query_only = False
        while index < len(tokens):
            token = tokens[index]
            if token == "--":
                index += 1
                break
            if token in {"--help", "-h", "--version", "-V"}:
                query_only = True
                index += 1
                continue
            if token == "-c":
                if index + 1 >= len(tokens):
                    return True
                return bool(scan_python_subset_lines(tokens[index + 1]))
            if token == "-m":
                return True
            if token in {"-W", "-X"}:
                if index + 1 >= len(tokens):
                    return True
                index += 2
                continue
            if token.startswith("-") and token != "-":
                index += 1
                continue
            break
        if index >= len(tokens):
            return not query_only
        if tokens[index] == "-":
            return True
        candidate = normalized_helper_path(tokens[index])
        return (
            candidate is None
            or not candidate.endswith(".py")
            or not trusted_helper_candidate_allowed(
                candidate,
                trusted_helper_paths,
            )
        )
    if program in {"bash", "dash", "ksh", "sh", "zsh"}:
        return True
    if program in {"node", "nodejs", "deno", "bun", "pwsh", "powershell"}:
        return True
    normalized_program = tokens[0].replace("\\", "/")
    if normalized_program.endswith("/"):
        return False
    explicit_local_path = (
        normalized_program.startswith(("./", "../", ".github/", "scripts/", "tools/", "out/", "target/"))
        or normalized_program.startswith("/")
    )
    return (
        normalized_program.endswith((".py", ".sh", ".bash", ".js", ".mjs", ".cjs", ".ps1"))
        or explicit_local_path
        and program
        not in {
            "cargo",
            "kagiroi-broker",
            "qemu",
            "qemu-img",
            "rustfmt",
            "xtask",
        }
        and not program.startswith("qemu-system-")
    )


def classified_raw_command(
    value,
    windows_context=False,
    trusted_helper_paths=frozenset(),
):
    windows_context = windows_context or windows_wrapper(value)
    target = wrapper_launcher_target(value)
    if (
        windows_context
        and "$(" not in target
        and "`" not in target
        and re.fullmatch(
        r"""(?i)\$env:[A-Za-z_][A-Za-z0-9_]*\s*=\s*(?:'[^'\r\n]*'|"[^"\r\n]*")""",
        target.strip(),
        )
    ):
        return False
    if re.fullmatch(
        r"""[A-Za-z_][A-Za-z0-9_]*=(?:'[^']*'|"[^"]*")""",
        target.strip(),
        flags=re.DOTALL,
    ):
        return False
    tokens = shell_command_tokens(target, windows_context)
    if not tokens:
        normalized = re.sub(r"['\"\\\\]", "", target)
        return any(
            non_shell_governed_token_kind(token)
            for token in re.findall(r"[A-Za-z0-9_./-]+", normalized)
        )
    if len(tokens) == 1 and re.match(
        r"^[A-Za-z_][A-Za-z0-9_]*=",
        tokens[0],
    ):
        return False
    basename = command_basename(tokens[0])
    if basename is None:
        return tokens[0].startswith(("$", "${"))
    if windows_context:
        basename = basename.lower()
    if basename in {"eval", "invoke-expression", "iex", "start-process"}:
        return True
    if basename == "kagiroi-broker":
        return not is_broker_command(value)
    if tuple(tokens) in broker_free_bootstrap_commands:
        return False
    if tokens[:5] == ["/usr/bin/python3", "-I", "-S", "-B", dawn_fido_launch_sources[0]]:
        args = tokens[5:]
        if args[:1] in (["--probe-guest"], ["--headless"]):
            args = args[1:]
        prefix = f"{dawn_fido_launch_sources[0]}@sha256:"
        identities = {item for item in trusted_helper_paths if item.startswith(prefix)}
        if args == [
            "--vendor", "$USB_VENDOR_ID", "--product", "$USB_PRODUCT_ID", "--location", "$USB_LOCATION_ID",
            "--codex-native-package", "$CODEX_NATIVE_PACKAGE", "--desktop-disk", "$DESKTOP_DISK",
        ] and identities == {prefix + dawn_fido_launch_sha256}:
            return False
    if local_helper_or_dynamic_launcher(tokens, trusted_helper_paths):
        return True
    first_argument = tokens[1] if len(tokens) > 1 else ""
    if basename == "cargo" and first_argument in {"--version", "-V", "--help", "help", "install"}:
        return False
    if (
        (basename in {"qemu", "qemu-img"} or basename.startswith("qemu-system-"))
        and first_argument in {"--version", "-version", "--help", "-help", "-h"}
    ):
        return False
    return (
        (basename == "cargo" and first_argument != "/")
        or basename in {"xtask", "rustfmt", "qemu", "qemu-img"}
        or basename.startswith("qemu-system-")
    )

def strip_blockquote_prefix(value):
    while True:
        match = re.match(r"^ {0,3}> ?", value)
        if not match:
            return value
        value = value[match.end():]

def strip_shell_comment(value):
    quote = None
    escaped = False
    for index, character in enumerate(value):
        if escaped:
            escaped = False
            continue
        if character == "\\" and quote != "'":
            escaped = True
            continue
        if quote is not None:
            if character == quote:
                quote = None
            continue
        if character in "'\"":
            quote = character
        elif character == "#" and (index == 0 or value[index - 1].isspace()):
            return value[:index].rstrip()
    return value

def shell_segments_with_operators(value):
    value = strip_shell_comment(value)
    segments = []
    start = 0
    index = 0
    quote = None
    escaped = False
    substitution_depth = 0
    while index < len(value):
        character = value[index]
        if escaped:
            escaped = False
            index += 1
            continue
        if character == "\\" and quote != "'":
            escaped = True
            index += 1
            continue
        if quote is not None:
            if character == quote:
                quote = None
            index += 1
            continue
        if character in "'\"":
            quote = character
            index += 1
            continue
        if value.startswith("$(", index) or (
            character in "<>" and index + 1 < len(value) and value[index + 1] == "("
        ):
            substitution_depth += 1
            index += 2
            continue
        if character == ")" and substitution_depth > 0:
            substitution_depth -= 1
            index += 1
            continue
        if substitution_depth == 0:
            operator = None
            operator_length = 0
            if value.startswith(("&&", "||"), index):
                operator = value[index:index + 2]
                operator_length = 2
            elif value.startswith("|&", index):
                operator = "|"
                operator_length = 2
            elif character == "|" and (index == 0 or value[index - 1] != ">"):
                operator = "|"
                operator_length = 1
            elif character == "&":
                previous = value[index - 1] if index else ""
                following = value[index + 1] if index + 1 < len(value) else ""
                if previous != ">" and following != ">":
                    operator = "&"
                    operator_length = 1
            elif character == ";":
                operator = ";"
                operator_length = 1
            if operator_length:
                segment = value[start:index].strip()
                if segment:
                    segments.append((segment, operator))
                index += operator_length
                start = index
                continue
        index += 1
    tail = value[start:].strip()
    if tail:
        segments.append((tail, None))
    return segments

def split_shell_segments(value):
    return [segment for segment, _ in shell_segments_with_operators(value)]

def quoted_assignment_payload(value):
    match = re.match(r"^(?:export\s+)?[A-Za-z_][A-Za-z0-9_]*\s*=\s*(['\"])(.*)$", value.strip(), re.DOTALL)
    if not match:
        return None
    quote, remainder = match.groups()
    escaped = False
    for index, character in enumerate(remainder):
        if character == quote and not escaped:
            return remainder[:index]
        escaped = character == "\\" and not escaped
        if character != "\\":
            escaped = False
    return None

def status_inverts_command(value):
    value = unwrap_standalone_code(strip_markdown_container(value)).lstrip()
    changed = True
    while changed:
        changed = False
        if value.startswith(("(", "{")):
            value = value[1:].lstrip()
            changed = True
        for control in ("if ", "while ", "until ", "then ", "do "):
            if value.startswith(control):
                value = value[len(control):].lstrip()
                changed = True
                break
    return value == "!" or value.startswith("! ") or value.startswith("!\t")

def dangerous_broker_composition(value):
    entries = shell_segments_with_operators(value)
    has_broker = any(is_broker_command(command_head(segment)) for segment, _ in entries)
    if has_broker and any(
        status_inverts_command(segment) and is_broker_command(command_head(segment))
        for segment, _ in entries
    ):
        return True
    if has_broker and any(operator not in {None, "&&"} for _, operator in entries):
        return True
    for segment, _ in entries:
        payload = quoted_assignment_payload(segment)
        if payload is not None and dangerous_broker_composition(payload):
            return True
        head = command_head(segment)
        target = wrapper_launcher_target(head)
        if target != head and dangerous_broker_composition(target):
            return True
    return False

def command_substitutions(value, shell_context):
    substitutions = []
    index = 0
    single_quoted = False
    double_quoted = False
    escaped = False
    while index + 1 < len(value):
        character = value[index]
        if escaped:
            escaped = False
            index += 1
            continue
        if character == "\\" and not single_quoted:
            escaped = True
            index += 1
            continue
        if character == "'" and not double_quoted:
            single_quoted = not single_quoted
            index += 1
            continue
        if character == '"' and not single_quoted:
            double_quoted = not double_quoted
            index += 1
            continue
        substitution_start = None
        if not single_quoted and value.startswith("$(", index):
            substitution_start = index + 2
        elif not single_quoted and not double_quoted and character in "<>" and value[index + 1] == "(":
            substitution_start = index + 2
        if substitution_start is not None:
            start = substitution_start
            cursor = start
            depth = 1
            inner_quote = None
            inner_escaped = False
            while cursor < len(value) and depth:
                current = value[cursor]
                if inner_escaped:
                    inner_escaped = False
                elif current == "\\" and inner_quote != "'":
                    inner_escaped = True
                elif inner_quote is not None:
                    if current == inner_quote:
                        inner_quote = None
                elif current in "'\"":
                    inner_quote = current
                elif value.startswith("$(", cursor):
                    depth += 1
                    cursor += 1
                elif current in "<>" and cursor + 1 < len(value) and value[cursor + 1] == "(":
                    depth += 1
                    cursor += 1
                elif current == ")":
                    depth -= 1
                    if depth == 0:
                        inner = value[start:cursor]
                        substitutions.extend(split_shell_segments(inner))
                        substitutions.extend(command_substitutions(inner, shell_context))
                        index = cursor
                        break
                cursor += 1
        index += 1
    if shell_context:
        opening = None
        single_quoted = False
        escaped = False
        for index, character in enumerate(value):
            if escaped:
                escaped = False
                continue
            if character == "\\" and not single_quoted:
                escaped = True
                continue
            if character == "'":
                single_quoted = not single_quoted
                continue
            if single_quoted or character != "`":
                continue
            if opening is None:
                opening = index + 1
            else:
                substitutions.extend(split_shell_segments(value[opening:index]))
                opening = None
    return substitutions

def execution_segments(value, shell_context):
    value = strip_shell_comment(value)
    segments = split_shell_segments(value) + command_substitutions(value, shell_context)
    nested = []
    for segment in segments:
        head = command_head(segment)
        target = wrapper_launcher_target(head)
        if target != head:
            nested.extend(execution_segments(target, True))
    return segments + nested

def inline_is_instruction(line, start, end):
    clause_start = 0
    for match in clause_separator_pattern.finditer(line[:start]):
        clause_start = match.end()
    clause_end = len(line)
    match = clause_separator_pattern.search(line, end)
    if match:
        clause_end = match.start()
    prefix = line[clause_start:start].strip().lower()
    suffix = line[end:clause_end].strip().lower()
    local_context = f"{prefix[-96:]} {suffix[:96:]}"
    if any(
        cue in local_context
        for cue in (
            "使わない", "実行しない", "起動しない", "使用しない", "禁止",
            "do not", "don't", "never", "must not", "should not",
        )
    ):
        return False
    prefix_tail = prefix[-64:]
    english_prefix = re.search(
        r"(?:^|[\s:：])(run|execute|invoke|use|launch|start|verify with|check with)\s*[:：]?\s*$",
        prefix_tail,
    )
    label_prefix = re.search(
        r"(?:^|[\s:：])(command|run command|execution command|実行コマンド)\s*[:：]\s*$",
        prefix_tail,
    )
    japanese_prefix = re.search(
        r"(?:実行|起動|使用|利用|呼び出し|検証|確認|走らせ)"
        r"(?:する|して|してください|せよ|します|に使う|コマンド)?\s*[:：]?\s*$",
        prefix_tail,
    )
    suffix_head = re.sub(r"^(?:を|で|により)\s*", "", suffix)
    japanese_suffix = suffix_head.startswith(
        ("実行", "起動", "使用", "利用", "呼び出", "検証", "確認", "走らせ")
    )
    return bool(english_prefix or label_prefix or japanese_prefix or japanese_suffix)

def command_candidates(line, in_shell_fence):
    candidates = []
    structural = False
    if in_shell_fence:
        candidates.append(line)
        structural = True
    elif line.startswith("    ") or line.startswith("\t"):
        candidates.append(strip_markdown_container(line))
        structural = True
    else:
        match = list_pattern.match(line)
        if match:
            candidates.append(strip_markdown_container(match.group(1)))
            structural = True
        elif line.lstrip().startswith("|") and line.rstrip().endswith("|"):
            candidates.extend(cell.strip() for cell in line.strip().strip("|").split("|") if cell.strip())
            structural = True

    if not in_shell_fence:
        for match in inline_code_pattern.finditer(line):
            whole_line = line.strip().rstrip(terminal_punctuation) == f"`{match.group(1)}`"
            if whole_line or inline_is_instruction(line, match.start(), match.end()):
                candidates.append(match.group(1))
        lowered = line.lower()
        negative = any(
            cue in lowered
            for cue in (
                "do not",
                "don't",
                "forbidden",
                "must not",
                "never",
                "should not",
                "使わない",
                "実行しない",
                "禁止",
            )
        )
        governed_present = any(
            non_shell_governed_token_kind(token)
            for token in re.findall(r"[A-Za-z0-9_.-]+", line)
        )
        if governed_present and not negative:
            imperative = re.match(
                r"^\s*(?:please\s+)?(?:run|execute|invoke|launch|start|use)\s+(.+)$",
                line,
                flags=re.IGNORECASE,
            )
            if imperative:
                candidates.append(imperative.group(1))
            elif re.search(
                r"(?:を|で)?\s*(?:実行|起動|使用|利用|呼び出|検証|確認)"
                r"(?:する|してください|せよ|します|すること)",
                line,
            ):
                candidates.append(strip_markdown_container(line))
    return candidates, structural

def command_text_has_violation(
    value,
    shell_context,
    windows_context=False,
    required_execution_class=None,
    trusted_helper_paths=frozenset(),
):
    if shell_context and re.search(
        r"(?:^|[;&|]\s*)[A-Za-z_][A-Za-z0-9_]*\s*\(\s*\)\s*\{",
        value,
    ):
        return True
    candidates, _ = command_candidates(value, shell_context)
    for candidate in candidates:
        candidate = unwrap_standalone_code(candidate)
        if (shell_context or "`" not in candidate) and dangerous_broker_composition(candidate):
            return True
        for segment in execution_segments(candidate, shell_context):
            wrapper_probe = unwrap_standalone_code(strip_markdown_container(segment))
            if re.match(
                r"^\s*(?:(?:[A-Za-z_][A-Za-z0-9_]*=\S+)\s+)*(?:exec|command)(?:\s|$)",
                wrapper_probe,
            ):
                return True
            head = command_head(segment)
            if is_broker_command(head, required_execution_class):
                continue
            if required_execution_class is not None and is_broker_command(head):
                return True
            head_tokens = shell_command_tokens(head, windows_context)
            if (
                shell_context
                and head_tokens
                and not (
                    len(head_tokens) == 1
                    and re.match(
                        r"^[A-Za-z_][A-Za-z0-9_]*=",
                        head_tokens[0],
                    )
                )
                and re.search(r"[`*?]", head_tokens[0])
            ):
                return True
            if classified_raw_command(
                head,
                windows_context,
                trusted_helper_paths,
            ):
                return True
    return False

def _scan_markdown_lines(
    markdown,
    required_execution_class=None,
    default_windows_context=False,
    trusted_helper_paths=frozenset(),
):
    violations = set()
    in_fence = False
    fence_character = ""
    fence_length = 0
    shell_fence = False
    windows_fence = default_windows_context
    continued_text = None
    continued_line = None
    continued_windows = False
    try:
        metadata_end = front_matter_end(markdown)
    except FrontMatterError as error:
        return [error.line_number]
    for line_number, raw_line in enumerate(markdown.splitlines(keepends=True), 1):
        if line_number <= metadata_end:
            continue
        line = raw_line.rstrip("\n")
        logical_line = strip_blockquote_prefix(line)
        if in_fence:
            stripped = logical_line.lstrip()
            marker_length = len(stripped) - len(stripped.lstrip(fence_character))
            if marker_length >= fence_length and not stripped[marker_length:].strip():
                in_fence = False
                fence_character = ""
                fence_length = 0
                shell_fence = False
                windows_fence = default_windows_context
                if continued_text and command_text_has_violation(
                    continued_text,
                    True,
                    continued_windows,
                    required_execution_class,
                    trusted_helper_paths,
                ):
                    violations.add(continued_line)
                continued_text = None
                continued_line = None
                continued_windows = False
                continue
        else:
            fence_match = fence_pattern.match(logical_line)
            if fence_match:
                marker, language = fence_match.groups()
                in_fence = True
                fence_character = marker[0]
                fence_length = len(marker)
                normalized_language = language.lower().strip("{}.")
                shell_fence = normalized_language in shell_fence_languages
                windows_fence = normalized_language in {"powershell", "pwsh", "cmd"}
                continue

        if in_fence and not shell_fence:
            continue

        continued = logical_line.endswith("\\")
        piece = logical_line[:-1] if continued else logical_line
        if continued_text is not None:
            continued_text += piece
            if continued:
                continue
            if command_text_has_violation(
                continued_text,
                True,
                continued_windows,
                required_execution_class,
                trusted_helper_paths,
            ):
                violations.add(continued_line)
            continued_text = None
            continued_line = None
            continued_windows = False
            continue
        if continued:
            continued_text = piece
            continued_line = line_number
            continued_windows = windows_fence
            continue
        if command_text_has_violation(
            logical_line,
            in_fence and shell_fence,
            windows_fence,
            required_execution_class,
            trusted_helper_paths,
        ):
            violations.add(line_number)
    if continued_text and command_text_has_violation(
        continued_text,
        True,
        continued_windows,
        required_execution_class,
        trusted_helper_paths,
    ):
        violations.add(continued_line)
    return sorted(violations)

def decode_yaml_double_quoted_scalar(value):
    if len(value) < 2 or value[0] != '"' or value[-1] != '"':
        return None
    escapes = {
        "0": "\0",
        "a": "\x07",
        "b": "\x08",
        "t": "\t",
        "\t": "\t",
        "n": "\n",
        "v": "\x0b",
        "f": "\x0c",
        "r": "\r",
        "e": "\x1b",
        " ": " ",
        '"': '"',
        "/": "/",
        "\\": "\\",
        "N": "\u0085",
        "_": "\u00a0",
        "L": "\u2028",
        "P": "\u2029",
    }
    decoded = []
    index = 1
    end = len(value) - 1
    while index < end:
        character = value[index]
        if character != "\\":
            decoded.append(character)
            index += 1
            continue
        index += 1
        if index >= end:
            return None
        escape = value[index]
        if escape in escapes:
            decoded.append(escapes[escape])
            index += 1
            continue
        widths = {"x": 2, "u": 4, "U": 8}
        width = widths.get(escape)
        if width is None or index + width >= end:
            return None
        digits = value[index + 1:index + 1 + width]
        if re.fullmatch(r"[0-9A-Fa-f]+", digits) is None:
            return None
        codepoint = int(digits, 16)
        if codepoint > 0x10FFFF or 0xD800 <= codepoint <= 0xDFFF:
            return None
        decoded.append(chr(codepoint))
        index += width + 1
    return "".join(decoded)

def parse_yaml_mapping_entry(value):
    content = value.lstrip(" ")
    dash = False
    if content.startswith("- "):
        dash = True
        content = content[2:].lstrip(" ")
    if not content:
        return None
    if content[0] == "'":
        index = 1
        decoded = []
        while index < len(content):
            if content[index] != "'":
                decoded.append(content[index])
                index += 1
                continue
            if index + 1 < len(content) and content[index + 1] == "'":
                decoded.append("'")
                index += 2
                continue
            raw_key = content[:index + 1]
            tail = content[index + 1:].lstrip(" ")
            if not tail.startswith(":"):
                return None
            return dash, raw_key, "".join(decoded), tail[1:]
        return None
    if content[0] == '"':
        index = 1
        escaped = False
        while index < len(content):
            character = content[index]
            if character == '"' and not escaped:
                raw_key = content[:index + 1]
                decoded = decode_yaml_double_quoted_scalar(raw_key)
                tail = content[index + 1:].lstrip(" ")
                if decoded is None or not tail.startswith(":"):
                    return None
                return dash, raw_key, decoded, tail[1:]
            if character == "\\" and not escaped:
                escaped = True
            else:
                escaped = False
            index += 1
        return None
    key, separator, scalar = content.partition(":")
    if not separator or not key.strip():
        return None
    raw_key = key.strip()
    return dash, raw_key, raw_key, scalar

def mask_github_expressions(value):
    masked = list(value)
    index = 0
    while True:
        start = value.find("${{", index)
        if start < 0:
            break
        end = value.find("}}", start + 3)
        if end < 0:
            end = len(value) - 2
        for offset in range(start, min(end + 2, len(masked))):
            masked[offset] = " "
        index = end + 2
    return "".join(masked)

def yaml_flow_execution_key_present(value):
    value = mask_github_expressions(strip_yaml_comment(value))
    flow_depth = 0
    index = 0
    while index < len(value):
        character = value[index]
        if character in "[{":
            flow_depth += 1
            index += 1
            continue
        if character in "]}":
            flow_depth = max(0, flow_depth - 1)
            index += 1
            continue
        if character in "'\"":
            quote = character
            start = index
            index += 1
            escaped = False
            decoded = []
            while index < len(value):
                current = value[index]
                if quote == "'" and current == "'" and index + 1 < len(value) and value[index + 1] == "'":
                    decoded.append("'")
                    index += 2
                    continue
                if current == quote and not escaped:
                    raw = value[start:index + 1]
                    key = (
                        "".join(decoded)
                        if quote == "'"
                        else decode_yaml_double_quoted_scalar(raw)
                    )
                    tail = value[index + 1:].lstrip(" ")
                    if flow_depth and key in {"run", "steps"} and tail.startswith(":"):
                        return True
                    index += 1
                    break
                decoded.append(current)
                if quote == '"' and current == "\\" and not escaped:
                    escaped = True
                else:
                    escaped = False
                index += 1
            continue
        if character.isalpha() or character == "_":
            start = index
            while index < len(value) and (
                value[index].isalnum() or value[index] in "_.-"
            ):
                index += 1
            key = value[start:index]
            tail = value[index:].lstrip(" ")
            if flow_depth and key in {"run", "steps"} and tail.startswith(":"):
                return True
            continue
        index += 1
    return False

def non_shell_governed_token_kind(token):
    token = token.lower()
    if token in {
        "cargo",
        "cargo.exe",
        "kagiroi-broker",
        "qemu",
        "qemu.exe",
        "qemu-img",
        "qemu-img.exe",
        "rustfmt",
        "rustfmt.exe",
        "xtask",
        "xtask.exe",
    }:
        return "raw_build"
    qemu = token.removesuffix(".exe")
    if qemu.startswith("qemu-system-") and len(qemu) > len("qemu-system-"):
        return "raw_build"
    return None


allowed_python_modules = {
    "argparse",
    "base64",
    "hashlib",
    "json",
    "os",
    "re",
    "shutil",
    "stat",
    "sys",
    "tempfile",
    "unicodedata",
    "urllib",
    "urllib.error",
    "urllib.parse",
    "urllib.request",
    "zipfile",
}
allowed_python_from_imports = {
    "__future__": {"annotations"},
    "dataclasses": {"dataclass"},
    "pathlib": {"Path", "PurePosixPath"},
    "typing": {"Mapping", "NoReturn", "Protocol"},
}
allowed_python_builtin_calls = {
    "SystemExit",
    "all",
    "any",
    "bytes",
    "dict",
    "enumerate",
    "frozenset",
    "int",
    "isinstance",
    "iter",
    "len",
    "list",
    "max",
    "min",
    "open",
    "print",
    "range",
    "set",
    "sorted",
    "str",
    "sum",
    "super",
    "tuple",
}
allowed_python_module_calls = {
    "argparse.ArgumentParser",
    "base64.b64decode",
    "hashlib.sha1",
    "hashlib.sha256",
    "json.dumps",
    "json.dump",
    "json.load",
    "json.loads",
    "os.chmod",
    "os.close",
    "os.fdopen",
    "os.fspath",
    "os.fstat",
    "os.fsync",
    "os.listdir",
    "os.link",
    "os.open",
    "os.path.abspath",
    "os.rename",
    "os.replace",
    "os.read",
    "os.stat",
    "re.compile",
    "re.match",
    "shutil.rmtree",
    "stat.S_IFMT",
    "stat.S_IMODE",
    "stat.S_ISDIR",
    "stat.S_ISLNK",
    "stat.S_ISREG",
    "tempfile.mkdtemp",
    "tempfile.mkstemp",
    "unicodedata.normalize",
    "urllib.parse.quote",
    "urllib.parse.urlsplit",
    "urllib.request.Request",
    "urllib.request.build_opener",
    "zipfile.ZipFile",
}
allowed_python_method_calls = {
    "_request",
    "add",
    "add_argument",
    "append",
    "as_posix",
    "casefold",
    "chmod",
    "cwd",
    "download_artifact",
    "encode",
    "exists",
    "fileno",
    "flush",
    "fullmatch",
    "from_bytes",
    "get",
    "get_json",
    "hexdigest",
    "infolist",
    "is_absolute",
    "is_dir",
    "is_file",
    "is_symlink",
    "items",
    "iterdir",
    "join",
    "joinpath",
    "lstat",
    "lstrip",
    "mkdir",
    "open",
    "parse_args",
    "pop",
    "read",
    "read_bytes",
    "read_text",
    "redirect_request",
    "relative_to",
    "remove_header",
    "removeprefix",
    "resolve",
    "rglob",
    "rstrip",
    "setdefault",
    "split",
    "sort",
    "startswith",
    "stat",
    "unlink",
    "update",
    "write",
}
python_reflection_names = {
    "__import__",
    "compile",
    "delattr",
    "eval",
    "exec",
    "getattr",
    "globals",
    "locals",
    "setattr",
    "vars",
}
blocked_python_module_roots = {
    "ctypes",
    "importlib",
    "multiprocessing",
    "pty",
    "runpy",
    "subprocess",
}


def scan_python_subset_lines(source, line_numbers=None):
    if line_numbers is None:
        line_numbers = list(range(1, len(source.splitlines()) + 1))

    def source_line(local_line):
        if not line_numbers:
            return 1
        index = max(0, min(local_line - 1, len(line_numbers) - 1))
        return line_numbers[index]

    try:
        tree = ast.parse(source)
    except (SyntaxError, ValueError) as error:
        return {source_line(getattr(error, "lineno", 1) or 1)}

    violations = set()
    parents = {
        child: parent
        for parent in ast.walk(tree)
        for child in ast.iter_child_nodes(parent)
    }
    aliases = {}
    local_callables = {
        node.name
        for node in ast.walk(tree)
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef))
    }
    imported_callables = set()
    reserved_bindings = (
        allowed_python_builtin_calls
        | python_reflection_names
        | {"__builtins__"}
    )

    def add(node):
        violations.add(source_line(getattr(node, "lineno", 1)))

    for node in ast.walk(tree):
        if isinstance(node, (ast.Import, ast.ImportFrom)) and not isinstance(
            parents.get(node),
            ast.Module,
        ):
            add(node)
        if isinstance(node, ast.Import):
            for item in node.names:
                module = item.name
                binding = item.asname or module.split(".", 1)[0]
                aliases[binding] = module if item.asname else module.split(".", 1)[0]
                if (
                    module not in allowed_python_modules
                    or binding in reserved_bindings
                ):
                    add(node)
        elif isinstance(node, ast.ImportFrom):
            module = node.module or ""
            allowed = allowed_python_from_imports.get(module, set())
            if node.level or not allowed:
                add(node)
            for item in node.names:
                binding = item.asname or item.name
                qualified = f"{module}.{item.name}"
                aliases[binding] = qualified
                imported_callables.add(binding)
                if (
                    item.name == "*"
                    or item.name not in allowed
                    or binding in reserved_bindings
                ):
                    add(node)

    protected_bindings = (
        set(aliases)
        | local_callables
        | imported_callables
        | allowed_python_builtin_calls
        | python_reflection_names
        | {"__builtins__"}
    )

    def simple_chain(node):
        parts = []
        cursor = node
        while isinstance(cursor, ast.Attribute):
            parts.append(cursor.attr)
            cursor = cursor.value
        if not isinstance(cursor, ast.Name):
            return None
        parts.append(cursor.id)
        parts.reverse()
        parts[0] = aliases.get(parts[0], parts[0])
        return ".".join(parts)

    def forbidden_chain(qualified):
        lowered = qualified.lower()
        root = lowered.split(".", 1)[0]
        tail = lowered.rsplit(".", 1)[-1]
        return (
            root in blocked_python_module_roots
            or lowered == "sys.modules"
            or lowered.startswith("sys.modules.")
            or lowered in python_reflection_names
            or (root == "builtins" and tail in python_reflection_names)
            or lowered in {
                "asyncio.create_subprocess_exec",
                "asyncio.create_subprocess_shell",
                "os.fork",
                "os.forkpty",
                "os.popen",
                "os.posix_spawn",
                "os.posix_spawnp",
                "os.startfile",
                "os.system",
                "shutil.which",
            }
            or lowered.startswith(("os.exec", "os.spawn"))
        )

    for node in ast.walk(tree):
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            if (
                node.name.startswith("__")
                and node.name.endswith("__")
                and node.name != "__init__"
            ) or node.name in reserved_bindings:
                add(node)
        if isinstance(node, ast.ClassDef) and node.name in reserved_bindings:
            add(node)
        if (
            isinstance(node, ast.ExceptHandler)
            and node.name in protected_bindings
        ):
            add(node)
        if isinstance(node, ast.arg) and (
            node.arg in protected_bindings
            or (
                node.arg.startswith("__")
                and node.arg.endswith("__")
            )
        ):
            add(node)
        if isinstance(node, ast.Name) and isinstance(
            node.ctx,
            (ast.Store, ast.Del),
        ):
            if (
                node.id in protected_bindings
                or (
                    node.id.startswith("__")
                    and node.id.endswith("__")
                )
            ):
                add(node)
        if isinstance(node, ast.Name) and isinstance(node.ctx, ast.Load):
            resolved = aliases.get(node.id, node.id)
            if (
                node.id == "__builtins__"
                or (
                    node.id.startswith("__")
                    and node.id.endswith("__")
                    and node.id != "__name__"
                )
                or node.id in python_reflection_names
                or forbidden_chain(resolved)
            ):
                add(node)
        elif isinstance(node, ast.Attribute):
            qualified = simple_chain(node)
            if (
                node.attr.startswith("__")
                and node.attr.endswith("__")
            ) or (
                qualified is not None
                and qualified not in allowed_python_module_calls
                and forbidden_chain(qualified)
            ):
                add(node)
        elif isinstance(node, (ast.Assign, ast.AnnAssign, ast.NamedExpr)):
            value = node.value
            qualified = simple_chain(value)
            if isinstance(value, ast.Name):
                qualified = aliases.get(value.id, value.id)
            if (
                isinstance(value, ast.Name)
                and (
                    value.id in aliases
                    or value.id in imported_callables
                    or value.id in local_callables
                )
            ) or (qualified is not None and forbidden_chain(qualified)):
                add(node)
        elif isinstance(node, ast.Call):
            qualified = simple_chain(node.func)
            if qualified is not None:
                if (
                    qualified not in allowed_python_module_calls
                    and forbidden_chain(qualified)
                ):
                    add(node)
                    continue
                if isinstance(node.func, ast.Name):
                    name = node.func.id
                    if (
                        name not in local_callables
                        and name not in imported_callables
                        and name not in allowed_python_builtin_calls
                    ):
                        add(node)
                    continue
                root = qualified.split(".", 1)[0]
                if root in allowed_python_modules:
                    if qualified not in allowed_python_module_calls:
                        add(node)
                elif node.func.attr not in allowed_python_method_calls:
                    add(node)
                continue
            if (
                not isinstance(node.func, ast.Attribute)
                or node.func.attr not in allowed_python_method_calls
            ):
                add(node)
    return violations


def scan_python_helper_lines(source):
    violations = set(unsafe_control_lines(source))
    lines = source.splitlines()
    if not lines or lines[0] != "#!/usr/bin/env python3":
        violations.add(1)
    violations.update(scan_python_subset_lines(source))
    return sorted(violations)


def leading_spaces(value):
    return len(value) - len(value.lstrip(" "))


def mask_yaml_syntax(value):
    masked = list(value)
    quote = None
    escaped = False
    index = 0
    while index < len(value):
        if quote is None and value.startswith("${{", index):
            end = value.find("}}", index + 3)
            if end < 0:
                return "".join(masked[:index])
            for position in range(index, end + 2):
                masked[position] = " "
            index = end + 2
            continue
        character = value[index]
        if quote is not None:
            masked[index] = " "
            if quote == '"' and character == "\\" and not escaped:
                escaped = True
            elif character == quote and not escaped:
                quote = None
            else:
                escaped = False
            index += 1
            continue
        if character in {"'", '"'}:
            quote = character
            masked[index] = " "
        elif character == "#" and (index == 0 or value[index - 1].isspace()):
            for position in range(index, len(value)):
                masked[position] = " "
            break
        index += 1
    return "".join(masked)


def yaml_forbidden_node_property(value):
    masked = mask_yaml_syntax(value)
    if re.search(
        r"(^|[\s,{\[])(?:<<\s*:|!!?[A-Za-z_][^\s,\]}]*)",
        masked,
    ):
        return True
    return re.search(
        r"(^|[\s:\-,{\[])[&*](?![&*])[\w.-]+",
        masked,
        flags=re.UNICODE,
    ) is not None


def decode_strict_yaml_scalar(value):
    value = strip_yaml_comment(value).strip()
    if not value:
        return None
    if value.startswith("'"):
        if len(value) < 2 or not value.endswith("'"):
            return None
        return value[1:-1].replace("''", "'")
    if value.startswith('"'):
        decoded = decode_yaml_double_quoted_scalar(value)
        if decoded is None or any(
            (ord(character) < 0x20 and character != "\t")
            or character in "\u0085\u2028\u2029"
            for character in decoded
        ):
            return None
        return decoded
    if value.startswith(("|", ">", "[", "{", "&", "*", "!")) or "\t" in value:
        return None
    return value


def workflow_scalar_owners(lines):
    owners = {}
    active = None
    for index, line in enumerate(lines):
        indentation = leading_spaces(line)
        if active is not None:
            owner_index, owner_indent = active
            if not line.strip() or indentation > owner_indent:
                owners[index] = owner_index
                continue
            active = None
        structural = mask_yaml_syntax(line)
        match = re.match(
            r"^ +(?:- +)?[A-Za-z_][A-Za-z0-9_-]*:\s*([|>][+-]?)\s*$",
            structural,
        )
        if match:
            active = (index, indentation)
    return owners


def workflow_steps_ranges(lines, scalar_owners):
    ranges = []
    violations = set()
    canonical_on = 0
    canonical_jobs = 0
    for index, line in enumerate(lines):
        if index in scalar_owners:
            continue
        structural = mask_yaml_syntax(line)
        if re.match(r"^on:(?:\s+[^#].*)?\s*$", structural):
            canonical_on += 1
        if re.match(r"^jobs:\s*(?:#.*)?$", structural):
            canonical_jobs += 1
        canonical = re.match(r"^( +)steps:\s*(?:#.*)?$", structural)
        if canonical:
            indentation = len(canonical.group(1))
            end = index + 1
            while end < len(lines):
                candidate = lines[end]
                if not candidate.strip() or candidate.lstrip().startswith("#"):
                    end += 1
                    continue
                candidate_indent = leading_spaces(candidate)
                if candidate_indent <= indentation:
                    if candidate_indent == indentation and candidate.lstrip().startswith("-"):
                        violations.add(end + 1)
                    break
                end += 1
            ranges.append((index, end, indentation))
            continue
        quoted_entry = parse_yaml_mapping_entry(line.lstrip())
        if quoted_entry is not None and quoted_entry[2] == "steps":
            violations.add(index + 1)
            continue
        if re.search(r"^\s*(?:[,{]\s*)?steps\s*:", structural):
            violations.add(index + 1)
    if canonical_on != 1 or canonical_jobs != 1:
        violations.add(1)
    return ranges, violations


def parse_workflow_run_field(lines, index, field_indent, scalar_owners):
    line = lines[index]
    content = line[field_indent:]
    if content.startswith("- "):
        content = content[2:]
    _, value = content.split(":", 1)
    value = strip_yaml_comment(value).strip()
    if value.startswith(">"):
        return None, {index + 1}
    if value.startswith("|"):
        if value not in {"|", "|-", "|+"}:
            return None, {index + 1}
        body = []
        cursor = index + 1
        base_indent = field_indent + 2
        while cursor < len(lines) and scalar_owners.get(cursor) == index:
            raw = lines[cursor]
            if raw.strip() and leading_spaces(raw) < base_indent:
                return None, {cursor + 1}
            body.append((cursor + 1, raw[base_indent:] if len(raw) >= base_indent else ""))
            cursor += 1
        if not body:
            return None, {index + 1}
        return body, set()
    scalar = decode_strict_yaml_scalar(value)
    if scalar is None:
        return None, {index + 1}
    return [(index + 1, line) for line in scalar.split("\n")], set()


workflow_shells = {"bash", "sh", "pwsh", "powershell", "python", "python3"}


def canonical_mapping_entry(line, indentation):
    if leading_spaces(line) != indentation:
        return None
    entry = parse_yaml_mapping_entry(line[indentation:])
    if entry is None:
        return None
    dash, raw_key, key, scalar = entry
    if dash or raw_key != key:
        return None
    return key, scalar


def workflow_job_bounds(lines, steps_index, steps_indent, violations):
    job_indent = steps_indent - 2
    if job_indent < 0:
        violations.add(steps_index + 1)
        return None
    job_start = None
    for index in range(steps_index - 1, -1, -1):
        if not lines[index].strip() or lines[index].lstrip().startswith("#"):
            continue
        if leading_spaces(lines[index]) == job_indent:
            job_start = index
            break
    if job_start is None:
        violations.add(steps_index + 1)
        return None
    job_entry = canonical_mapping_entry(lines[job_start], job_indent)
    if (
        job_entry is None
        or strip_yaml_comment(job_entry[1]).strip()
    ):
        violations.add(job_start + 1)
        return None
    job_end = job_start + 1
    while job_end < len(lines):
        if (
            lines[job_end].strip()
            and not lines[job_end].lstrip().startswith("#")
            and leading_spaces(lines[job_end]) <= job_indent
        ):
            break
        job_end += 1
    return job_start, job_end


def workflow_job_execution_class(
    lines,
    steps_index,
    steps_indent,
    violations,
):
    bounds = workflow_job_bounds(
        lines,
        steps_index,
        steps_indent,
        violations,
    )
    if bounds is None:
        return None, steps_index + 1
    job_start, job_end = bounds
    env_indices = [
        index
        for index in range(job_start + 1, job_end)
        if canonical_mapping_entry(lines[index], steps_indent) is not None
        and canonical_mapping_entry(lines[index], steps_indent)[0] == "env"
    ]
    if len(env_indices) > 1:
        violations.update(index + 1 for index in env_indices)
        return None, job_start + 1
    if not env_indices:
        return None, job_start + 1
    env_index = env_indices[0]
    _, env_scalar = canonical_mapping_entry(lines[env_index], steps_indent)
    if strip_yaml_comment(env_scalar).strip():
        violations.add(env_index + 1)
        return None, job_start + 1
    env_end = env_index + 1
    while env_end < job_end:
        if (
            lines[env_end].strip()
            and not lines[env_end].lstrip().startswith("#")
            and leading_spaces(lines[env_end]) <= steps_indent
        ):
            break
        env_end += 1
    marker_indices = [
        index
        for index in range(env_index + 1, env_end)
        if canonical_mapping_entry(lines[index], steps_indent + 2) is not None
        and canonical_mapping_entry(lines[index], steps_indent + 2)[0]
        == "KAGIROI_JOB_EXECUTION_CLASS"
    ]
    if len(marker_indices) > 1:
        violations.update(index + 1 for index in marker_indices)
        return None, job_start + 1
    if not marker_indices:
        return None, job_start + 1
    marker_index = marker_indices[0]
    _, raw = canonical_mapping_entry(lines[marker_index], steps_indent + 2)
    execution_class = decode_strict_yaml_scalar(raw)
    if execution_class not in broker_execution_classes:
        violations.add(marker_index + 1)
        return None, job_start + 1
    return execution_class, job_start + 1


def workflow_default_shell_at(lines, start, end, indentation, violations):
    defaults = []
    for index in range(start, end):
        entry = canonical_mapping_entry(lines[index], indentation)
        if entry is not None and entry[0] == "defaults":
            defaults.append(index)
    if len(defaults) > 1:
        violations.update(index + 1 for index in defaults)
        return None
    if not defaults:
        return None
    defaults_index = defaults[0]
    run_indices = []
    cursor = defaults_index + 1
    while cursor < end:
        line = lines[cursor]
        if line.strip() and leading_spaces(line) <= indentation:
            break
        entry = canonical_mapping_entry(line, indentation + 2)
        if entry is not None and entry[0] == "run":
            run_indices.append(cursor)
        cursor += 1
    if len(run_indices) > 1:
        violations.update(index + 1 for index in run_indices)
        return None
    if not run_indices:
        return None
    run_index = run_indices[0]
    shell_indices = []
    cursor = run_index + 1
    while cursor < end:
        line = lines[cursor]
        if line.strip() and leading_spaces(line) <= indentation + 2:
            break
        entry = canonical_mapping_entry(line, indentation + 4)
        if entry is not None and entry[0] == "shell":
            shell_indices.append(cursor)
        cursor += 1
    if len(shell_indices) != 1:
        if len(shell_indices) > 1:
            violations.update(index + 1 for index in shell_indices)
        return None
    shell_index = shell_indices[0]
    _, raw = canonical_mapping_entry(lines[shell_index], indentation + 4)
    shell = decode_strict_yaml_scalar(raw)
    if shell not in workflow_shells:
        violations.add(shell_index + 1)
        return None
    return shell


def default_workflow_shell(lines, steps_index, steps_indent, violations):
    job_start = None
    for index in range(steps_index - 1, -1, -1):
        if not lines[index].strip() or lines[index].lstrip().startswith("#"):
            continue
        if leading_spaces(lines[index]) == steps_indent - 2:
            job_start = index
            break
    if job_start is None:
        violations.add(steps_index + 1)
        return None

    global_shell = workflow_default_shell_at(lines, 0, job_start, 0, violations)
    job_shell = workflow_default_shell_at(
        lines,
        job_start + 1,
        steps_index,
        steps_indent,
        violations,
    )
    if job_shell is not None:
        return job_shell
    if global_shell is not None:
        return global_shell

    runners = []
    runner_line = steps_index + 1
    for index in range(job_start + 1, steps_index):
        entry = canonical_mapping_entry(lines[index], steps_indent)
        if entry is not None and entry[0] == "runs-on":
            runner_line = index + 1
            runner = decode_strict_yaml_scalar(entry[1])
            if runner is None:
                violations.add(index + 1)
                return None
            runners.append(runner.lower())
    if len(runners) != 1:
        violations.add(runner_line)
        return None
    runner = runners[0]
    if "${{" in runner:
        if "matrix.os" not in runner:
            violations.add(runner_line)
            return None
        strategy_indices = [
            index
            for index in range(job_start + 1, steps_index)
            if canonical_mapping_entry(lines[index], steps_indent) is not None
            and canonical_mapping_entry(lines[index], steps_indent)[0] == "strategy"
        ]
        if len(strategy_indices) != 1:
            violations.add(runner_line)
            return None
        strategy_index = strategy_indices[0]
        strategy_end = strategy_index + 1
        while strategy_end < steps_index:
            if (
                lines[strategy_end].strip()
                and leading_spaces(lines[strategy_end]) <= steps_indent
            ):
                break
            strategy_end += 1
        matrix_indices = [
            index
            for index in range(strategy_index + 1, strategy_end)
            if canonical_mapping_entry(lines[index], steps_indent + 2) is not None
            and canonical_mapping_entry(lines[index], steps_indent + 2)[0] == "matrix"
        ]
        if len(matrix_indices) != 1:
            violations.add(runner_line)
            return None
        matrix_index = matrix_indices[0]
        matrix_end = matrix_index + 1
        while matrix_end < strategy_end:
            if (
                lines[matrix_end].strip()
                and leading_spaces(lines[matrix_end]) <= steps_indent + 2
            ):
                break
            matrix_end += 1
        matrix_runners = []
        for index in range(matrix_index + 1, matrix_end):
            entry = parse_yaml_mapping_entry(lines[index].lstrip())
            if entry is None or entry[2] != "os":
                continue
            value = decode_strict_yaml_scalar(entry[3])
            if value is None or "${{" in value:
                violations.add(index + 1)
                return None
            matrix_runners.append(value.lower())
        if not matrix_runners:
            violations.add(runner_line)
            return None
        runners = matrix_runners
    if all(any(name in runner for name in ("ubuntu", "macos", "linux")) for runner in runners):
        return "bash"
    if all("windows" in runner for runner in runners):
        return "pwsh"
    violations.add(runner_line)
    return None


def validate_external_action_step(step, violations):
    value = step["uses_value"]
    line_number = step["uses_line"]
    if value is None or line_number is None:
        return
    match = re.fullmatch(
        r"([A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+)@([0-9a-f]{40})",
        value,
    )
    if match is None:
        violations.add(line_number)
        return
    action, revision = match.groups()
    policy = official_action_policy.get(action)
    if policy is None or revision not in policy["refs"]:
        violations.add(line_number)
        return
    for input_name, input_line in step["with_values"].items():
        if (
            input_name in executable_action_input_names
            or input_name not in policy["inputs"]
        ):
            violations.add(input_line)


def strict_workflow_runs(workflow):
    lines = workflow.splitlines()
    scalar_owners = workflow_scalar_owners(lines)
    step_ranges, violations = workflow_steps_ranges(lines, scalar_owners)
    for index, line in enumerate(lines):
        if index in scalar_owners or not line.strip() or line.lstrip().startswith("#"):
            continue
        if yaml_forbidden_node_property(line):
            violations.add(index + 1)
        if yaml_flow_execution_key_present(line):
            violations.add(index + 1)

    runs = []
    for steps_index, end, steps_indent in step_ranges:
        required_execution_class, job_header_line = workflow_job_execution_class(
            lines,
            steps_index,
            steps_indent,
            violations,
        )
        default_shell = default_workflow_shell(
            lines,
            steps_index,
            steps_indent,
            violations,
        )
        current = None

        def finish_current():
            if current is None:
                return
            validate_external_action_step(current, violations)
            runs.extend(current["runs"])

        for index in range(steps_index + 1, end):
            if index in scalar_owners:
                continue
            line = lines[index]
            if not line.strip() or line.lstrip().startswith("#"):
                continue
            indentation = leading_spaces(line)
            content = line[indentation:]
            if indentation == steps_indent + 2 and content.startswith("- "):
                finish_current()
                current = {
                    "runs": [],
                    "shell": default_shell,
                    "shell_explicit": False,
                    "shell_line": None,
                    "uses": False,
                    "uses_value": None,
                    "uses_line": None,
                    "with_declared": False,
                    "with_open": False,
                    "with_values": {},
                    "seen_fields": set(),
                    "required_execution_class": required_execution_class,
                    "job_header_line": job_header_line,
                }
                field = content[2:]
                if field.startswith(("{", "[")):
                    violations.add(index + 1)
                    continue
                field_indent = indentation + 2
            elif (
                current is not None
                and current["with_open"]
                and indentation == steps_indent + 6
            ):
                entry = canonical_mapping_entry(line, indentation)
                if entry is None:
                    violations.add(index + 1)
                    continue
                input_name, raw_input = entry
                if (
                    input_name in current["with_values"]
                    or not input_name
                    or yaml_forbidden_node_property(raw_input)
                ):
                    violations.add(index + 1)
                    continue
                scalar = strip_yaml_comment(raw_input).strip()
                if scalar.startswith(("|", ">")):
                    if scalar not in {"|", "|-", "|+", ">", ">-", ">+"}:
                        violations.add(index + 1)
                        continue
                elif decode_strict_yaml_scalar(raw_input) is None:
                    violations.add(index + 1)
                    continue
                current["with_values"][input_name] = index + 1
                continue
            elif (
                current is not None
                and current["with_open"]
                and indentation > steps_indent + 4
            ):
                violations.add(index + 1)
                continue
            elif current is not None and indentation == steps_indent + 4:
                field = content
                field_indent = indentation
            else:
                masked = mask_yaml_syntax(content)
                if indentation <= steps_indent + 4 and (
                    re.match(r"(?:-\s+)?(?:run|shell)\s*:", masked)
                    or (content.startswith(("'", '"')) and ":" in content)
                ):
                    violations.add(index + 1)
                continue
            if field.startswith(("'", '"')):
                violations.add(index + 1)
                continue
            match = re.match(r"([A-Za-z_][A-Za-z0-9_-]*):(.*)$", field)
            if not match:
                violations.add(index + 1)
                continue
            key = match.group(1)
            if key in current["seen_fields"]:
                violations.add(index + 1)
                continue
            current["seen_fields"].add(key)
            current["with_open"] = False
            if key == "shell":
                shell = decode_strict_yaml_scalar(match.group(2))
                if current["shell_explicit"] or shell not in workflow_shells:
                    violations.add(index + 1)
                else:
                    current["shell"] = shell
                    current["shell_explicit"] = True
                    current["shell_line"] = index + 1
            elif key == "run":
                run, field_violations = parse_workflow_run_field(
                    lines,
                    index,
                    field_indent,
                    scalar_owners,
                )
                violations.update(field_violations)
                if current["runs"] or current["uses"] or run is None:
                    violations.add(index + 1)
                elif run is not None:
                    current["runs"].append(
                        {
                            "lines": run,
                            "shell_ref": current,
                            "header_line": index + 1,
                        }
                    )
            elif key == "uses":
                value = decode_strict_yaml_scalar(match.group(2))
                governed_local_action = (
                    value is None
                    or value.startswith("./")
                    or "${{" in value
                )
                if (
                    current["uses"]
                    or current["runs"]
                    or governed_local_action
                ):
                    violations.add(index + 1)
                if (
                    governed_local_action
                    and current["required_execution_class"] is None
                ):
                    violations.add(current["job_header_line"])
                current["uses"] = True
                current["uses_value"] = value
                current["uses_line"] = index + 1
            elif key == "with":
                if (
                    strip_yaml_comment(match.group(2)).strip()
                    or current["with_declared"]
                ):
                    violations.add(index + 1)
                current["with_declared"] = True
                current["with_open"] = True
        finish_current()
    for run in runs:
        if run["shell_ref"]["shell"] is None:
            violations.add(run["header_line"])
    return runs, violations


def heredoc_body(run_lines, start):
    line_number, text = run_lines[start]
    command_line = strip_shell_comment(text)
    match = re.search(
        r"<<-?(['\"]?)([A-Za-z_][A-Za-z0-9_]*)\1\s*$",
        command_line,
    )
    if not match:
        return None
    delimiter = match.group(2)
    body = []
    cursor = start + 1
    while cursor < len(run_lines):
        candidate_line, candidate = run_lines[cursor]
        if candidate.strip() == delimiter:
            return {
                "opener_line": line_number,
                "command": command_line[:match.start()].rstrip(),
                "body": body,
                "end": cursor,
            }
        body.append((candidate_line, candidate))
        cursor += 1
    return {
        "opener_line": line_number,
        "command": command_line[:match.start()].rstrip(),
        "body": body,
        "end": len(run_lines) - 1,
        "unterminated": True,
    }


def scan_posix_workflow_lines(
    run_lines,
    required_execution_class,
    trusted_helper_paths,
):
    violations = set()
    executable = []
    index = 0
    while index < len(run_lines):
        heredoc = heredoc_body(run_lines, index)
        if heredoc is None:
            executable.append(run_lines[index])
            index += 1
            continue
        if heredoc.get("unterminated"):
            violations.add(heredoc["opener_line"])
        command_tokens = shell_command_tokens(heredoc["command"])
        program = (command_basename(command_tokens[0]) or "") if command_tokens else ""
        if program in {"python", "python3"}:
            body_source = "\n".join(text for _, text in heredoc["body"])
            body_lines = [line for line, _ in heredoc["body"]]
            violations.update(scan_python_subset_lines(body_source, body_lines))
        elif program == "cat":
            executable.append((heredoc["opener_line"], heredoc["command"]))
        else:
            violations.add(heredoc["opener_line"])
        index = heredoc["end"] + 1

    def open_quote(value):
        quote = None
        escaped = False
        for character in value:
            if escaped:
                escaped = False
                continue
            if character == "\\" and quote != "'":
                escaped = True
                continue
            if quote is None and character in {"'", '"'}:
                quote = character
            elif quote == character:
                quote = None
        return quote

    continued_text = None
    continued_line = None
    concatenate_without_newline = False
    for line_number, line in executable:
        if continued_text is not None:
            separator = "" if concatenate_without_newline else "\n"
            continued_text += separator + line
        else:
            continued_text = line
            continued_line = line_number
        if continued_text.endswith("\\") and open_quote(continued_text) != "'":
            continued_text = continued_text[:-1]
            concatenate_without_newline = True
            continue
        concatenate_without_newline = False
        if open_quote(continued_text) is not None:
            if "\n" not in continued_text and continued_text.lstrip().startswith("#"):
                continued_text = None
                continued_line = None
                continue
            continue
        if command_text_has_violation(
            continued_text,
            True,
            False,
            required_execution_class,
            trusted_helper_paths,
        ):
            violations.add(continued_line)
        continued_text = None
        continued_line = None
    if continued_text is not None and continued_text.strip():
        if (
            open_quote(continued_text) is not None
            or concatenate_without_newline
            or command_text_has_violation(
                continued_text,
                True,
                False,
                required_execution_class,
                trusted_helper_paths,
            )
        ):
            violations.add(continued_line)
    return violations


def mask_powershell_strings(value):
    masked = list(value)
    quote = None
    index = 0
    while index < len(value):
        character = value[index]
        if quote is not None:
            masked[index] = " "
            if character == quote:
                if index + 1 < len(value) and value[index + 1] == quote:
                    masked[index + 1] = " "
                    index += 1
                else:
                    quote = None
        elif character in {"'", '"'}:
            quote = character
            masked[index] = " "
        elif character == "#":
            for position in range(index, len(value)):
                masked[position] = " "
            break
        index += 1
    return "".join(masked)


def powershell_subexpression_present(value):
    single_quoted = False
    double_quoted = False
    index = 0
    while index < len(value):
        character = value[index]
        if character == "`":
            index += 2
            continue
        if character == "'" and not double_quoted:
            if single_quoted and index + 1 < len(value) and value[index + 1] == "'":
                index += 2
                continue
            single_quoted = not single_quoted
        elif character == '"' and not single_quoted:
            double_quoted = not double_quoted
        elif not single_quoted and value.startswith("$(", index):
            return True
        index += 1
    return False


def scan_powershell_workflow_lines(
    run_lines,
    required_execution_class,
    trusted_helper_paths,
):
    violations = set()
    for line_number, line in run_lines:
        masked = mask_powershell_strings(line)
        governed_tokens = [
            token
            for token in re.findall(r"[A-Za-z0-9_.-]+", masked)
            if non_shell_governed_token_kind(token)
        ]
        if re.fullmatch(
            r"\s*\[void\]\[System\.Management\.Automation\.Language\.Parser\]"
            r"::ParseFile\(\s*",
            masked,
            flags=re.IGNORECASE,
        ) or re.fullmatch(
            r"\s*\[ref\]\$[A-Za-z_][A-Za-z0-9_]*\s*,?\s*",
            masked,
            flags=re.IGNORECASE,
        ):
            continue
        if (
            powershell_subexpression_present(line)
            or re.search(
                r"(?i)(^|[;|()\s])(?:Set-Alias|New-Alias|Invoke-Command|"
                r"Start-Job)(?=$|[\s(;{])",
                masked,
            )
            or re.search(
                r"(?i)\b(?:System\.)?(?:Diagnostics\.Process|Activator|"
                r"Reflection\.Assembly|Management\.Automation\.Runspaces)"
                r"[^\r\n]*::",
                masked,
            )
            or (
                governed_tokens
                and (
                    "{" in masked
                    or "}" in masked
                    or re.search(r"\|\s*\S", masked)
                )
            )
        ):
            violations.add(line_number)
            continue
        if re.match(r"(?i)^\s*(?:if|foreach|for|while|switch)\s*\(", masked):
            if governed_tokens:
                violations.add(line_number)
            continue
        variable_expression = re.match(r"^\s*\$[A-Za-z_][A-Za-z0-9_:]*\s*(.*)$", masked)
        if variable_expression:
            remainder = variable_expression.group(1).lstrip()
            if remainder.startswith("="):
                right_hand_side = remainder[1:].lstrip()
                if right_hand_side and (
                    "`" in right_hand_side
                    or re.search(r"(^|[;|(\s])&\s*\S", right_hand_side)
                    or (
                        governed_tokens
                        and command_text_has_violation(
                            right_hand_side,
                            True,
                            True,
                            required_execution_class,
                            trusted_helper_paths,
                        )
                    )
                ):
                    violations.add(line_number)
                continue
            if not remainder or remainder.startswith((",", ")", ".", "|", "[")):
                continue
            violations.add(line_number)
            continue
        if (
            "`" in masked
            or re.search(
                r"(?i)(^|[;|()\s])(?:Start-Process|Invoke-Expression|iex)(?=$|[\s(;])",
                masked,
            )
            or re.search(r"(^|[;|(\s])&\s*\S", masked)
        ):
            violations.add(line_number)
            continue
        if command_text_has_violation(
            masked,
            True,
            True,
            required_execution_class,
            trusted_helper_paths,
        ):
            violations.add(line_number)
    return violations


def scan_workflow_run_lines(workflow, trusted_helper_paths=frozenset()):
    violations = set(unsafe_control_lines(workflow))
    runs, structural = strict_workflow_runs(workflow)
    violations.update(structural)
    for run in runs:
        shell = run["shell_ref"]["shell"]
        required_execution_class = run["shell_ref"]["required_execution_class"]
        run_violations = set()
        contract_probe_violations = set()
        if shell in {"pwsh", "powershell"}:
            run_violations.update(
                scan_powershell_workflow_lines(
                    run["lines"],
                    required_execution_class,
                    trusted_helper_paths,
                )
            )
            if required_execution_class is None:
                contract_probe_violations.update(
                    scan_powershell_workflow_lines(
                        run["lines"],
                        "__missing_job_execution_class__",
                        trusted_helper_paths,
                    )
                )
        elif shell in {"bash", "sh"}:
            run_violations.update(
                scan_posix_workflow_lines(
                    run["lines"],
                    required_execution_class,
                    trusted_helper_paths,
                )
            )
            if required_execution_class is None:
                contract_probe_violations.update(
                    scan_posix_workflow_lines(
                        run["lines"],
                        "__missing_job_execution_class__",
                        trusted_helper_paths,
                    )
                )
        elif shell in {"python", "python3"}:
            source = "\n".join(text for _, text in run["lines"])
            line_numbers = [line for line, _ in run["lines"]]
            run_violations.update(scan_python_subset_lines(source, line_numbers))
            contract_probe_violations.update(run_violations)
        violations.update(run_violations)
        if required_execution_class is None and contract_probe_violations:
            violations.add(run["shell_ref"]["job_header_line"])
    return sorted(violations)


def scan_document_lines(
    source,
    document_kind,
    trusted_helper_paths=frozenset(),
):
    violations = set(unsafe_control_lines(source))
    if document_kind == DocumentKind.INSTRUCTION_MARKDOWN:
        violations.update(
            _scan_markdown_lines(
                source,
                trusted_helper_paths=trusted_helper_paths,
            )
        )
    elif document_kind == DocumentKind.WORKFLOW:
        violations.update(scan_workflow_run_lines(source, trusted_helper_paths))
    elif document_kind == DocumentKind.PYTHON_HELPER:
        violations.update(scan_python_helper_lines(source))
    elif document_kind == DocumentKind.UNSUPPORTED_HELPER:
        violations.add(1)
    else:
        raise RuntimeError(f"unsupported_document_kind:{document_kind!r}")
    return sorted(violations)


def write_manifest_exclusive(path, manifest):
    if not path or "\0" in path:
        raise RuntimeError("snapshot_manifest_path_invalid")
    normalized, components = lexically_confined_path(
        path,
        "snapshot_manifest",
    )
    if components[0] != "out" or not normalized.endswith(".json"):
        raise RuntimeError("snapshot_manifest_requires_out_json_path")
    absolute = os.path.abspath(path)
    parent = os.path.dirname(absolute)
    if (
        not os.path.isdir(parent)
        or os.path.islink(parent)
        or os.path.realpath(parent) != parent
    ):
        raise RuntimeError("snapshot_manifest_parent_invalid")
    payload = (
        json.dumps(
            manifest,
            ensure_ascii=False,
            sort_keys=True,
            separators=(",", ":"),
        )
        + "\n"
    ).encode("utf-8")
    descriptor = os.open(
        absolute,
        os.O_WRONLY
        | os.O_CREAT
        | os.O_EXCL
        | getattr(os, "O_NOFOLLOW", 0)
        | getattr(os, "O_CLOEXEC", 0),
        0o600,
    )
    try:
        offset = 0
        while offset < len(payload):
            written = os.write(descriptor, payload[offset:])
            if written <= 0:
                raise RuntimeError("snapshot_manifest_short_write")
            offset += written
        os.fsync(descriptor)
    finally:
        os.close(descriptor)


def main(arguments=None):
    if arguments is None:
        arguments = sys.argv[1:]
    manifest_path = None
    isolated_document = arguments == ["--isolated-document"]
    if arguments and not isolated_document:
        if len(arguments) != 2 or arguments[0] != "--manifest-out":
            raise RuntimeError("runbook_scanner_invalid_arguments")
        manifest_path = arguments[1]

    with RunbookCommandGovernanceSnapshotV2(isolated_document=isolated_document) as snapshot:
        snapshot.build()
        trusted_helpers = set()
        for path in sorted(snapshot.document_paths):
            record = snapshot.files[path]
            if (
                record.kind == DocumentKind.PYTHON_HELPER
                and not scan_python_helper_lines(record.text)
            ):
                trusted_helpers.add(
                    f"{path}{trusted_helper_digest_separator}{record.sha256}"
                )
        if dawn_fido_launch_sources[0] in snapshot.files:
            trusted_helpers.add(f"{dawn_fido_launch_sources[0]}@sha256:{dawn_fido_launch_sha256}")
        trusted_helpers = frozenset(trusted_helpers)

        violations = []
        for path in sorted(snapshot.document_paths):
            record = snapshot.files[path]
            lines = record.text.split("\n")
            for line_number in scan_document_lines(
                record.text,
                record.kind,
                trusted_helpers,
            ):
                detail = (
                    lines[line_number - 1].replace("\t", "    ")
                    if 0 < line_number <= len(lines)
                    else ""
                )
                violations.append((path, line_number, detail))

        snapshot.revalidate()
        if manifest_path is not None:
            write_manifest_exclusive(
                manifest_path,
                snapshot.manifest(violations, trusted_helpers),
            )
        for path, line_number, detail in violations:
            print(f"{path}\t{line_number}\t{detail}")

if __name__ == "__main__":
    main()
