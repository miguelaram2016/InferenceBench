# Running model-generated code (`python_exec`)

Default: **disabled**. The check is reported as `skipped` with the reason; nothing executes. Enable per config with `code_exec`:

| mode | isolation | status |
|---|---|---|
| `{"mode":"disabled"}` (default) | no execution | implemented, tested |
| `{"mode":"container","image":"python:3.12-slim","memory_mb":256,"timeout_s":10,"runtime":"docker"}` | throwaway container: `--network none`, read-only root, read-only code mount, all capabilities dropped, `no-new-privileges`, uid 65534, 64 pids, 1 CPU, memory+swap limit, no IPC, in-container `timeout -s KILL`, `--pull never`, label `ib-exec=1`; stale labelled containers are removed before each run; runtime or local image missing => skipped (fail closed) | argv construction unit-tested; **validated on Windows + Docker Desktop 29.0.1 (WSL2 backend)** with `IB_CONTAINER_TESTS=1 IB_CONTAINER_IMAGE=<local python image> cargo test --lib sandbox -- --test-threads=1`: no network, no host filesystem, read-only root and code mount, no credentials, memory limit (512 MB allocation in a 64 MB container was killed, exit 137; controls show the same code succeeds without the flags), timeout kill + removal, stale-container sweeper, and abrupt client kill (the in-container timer removed the container within 15 s). Not validated: Linux/macOS hosts, rootless/podman, gVisor-class isolation, CPU/pids limit enforcement (flags present, not exercised) |
| `{"mode":"trusted","i_understand_unrestricted":true}` | **none**. Environment cleared (no credentials inherited), fresh temp working directory, hard-kill timeout. The code can still read files and use the network as your user. Not a sandbox | tested: timeout, credential hiding, working directory |

Limits to know: killing the `inferencebench` process mid-evaluation cannot run the kill hook; the in-container `timeout` and the pre-run sweeper bound the damage. Linux/macOS sandboxing without a container runtime (seccomp, sandbox-exec) is not implemented; the answer there is "skipped".

## Hardening after independent review (validated against the code)
- **Pass requires a completion marker.** A random per-run marker is printed after the last assert; exit code 0 without it is a failure ("exited before the tests completed"), so `exit(0)`/`os._exit(0)` cannot pass. A model that deliberately reads the script file to find the marker is not prevented (the file is readable inside the sandbox).
- **Sweeper no longer kills siblings.** Containers carry `ib-exec-ts`; only non-running ones or ones older than 10 minutes are removed.
- **Docker's own errors (exit 125-127) are `skipped`, not model failures.** Host deadline = in-container limit + 30 s start-up slack. stdout/stderr are drained on threads with a 4 KB tail cap (no pipe deadlock). Scratch directories are created exclusively with an unpredictable name.
- Re-validated against real Docker after these changes (18 sandbox tests, incl. network, filesystem, credentials, memory, timeout, abrupt kill, sweeper).
- Resolved since: grading now runs after the measured window; the image identifiers are recorded; trusted-mode timeout kills the whole process tree (below).
- (historical note) was open: grandchildren.

## `image_digest`: image ID versus OCI manifest digest

These are two different identifiers and the pin accepts either; the run record says which one matched (`code_exec.json`: `image_id`, `repo_digests`, `pin_verified`, `pin_kind`).

| | what it is | changes when | where it comes from |
|---|---|---|---|
| **local image ID** | digest of the image *config* blob (classic Docker store); with the containerd image store it can be the manifest/index digest instead | the image is rebuilt or re-imported locally | `docker image inspect --format {{.Id}}` |
| **OCI manifest digest** | digest of the manifest the registry serves for a tag; the registry-side identity | the publisher pushes new content to the tag | `RepoDigests` (`repo@sha256:...`); **absent for locally built or loaded images** |

Pin the manifest digest when you pull from a registry and want "exactly what the publisher shipped"; pin the image ID when the image was built or loaded locally (it has no manifest digest). `sha256:...` and `repo@sha256:...` are accepted; a tag is not a pin. Matching is exact (case-insensitive hex), never a prefix. If the image cannot be inspected, or matches neither, the check is **skipped** (fail closed). Neither identifier proves the image is *safe*, only that it is the one you reviewed.

## Process-tree kill in trusted mode

On timeout the grader kills the child **and its descendants**: `taskkill /F /T` on Windows; on Unix the child leads its own process group (`process_group(0)`) and the group gets `SIGKILL`. Regression: a script that spawns a sleeping grandchild is timed out and the grandchild must be gone (`trusted_timeout_kills_the_whole_process_tree`; verified to fail when the tree kill is disabled). Limits: a descendant that deliberately escapes (new session on Unix, a Windows job breakaway, a detached service start) is not reachable by this mechanism; that is exactly why trusted mode is documented as unrestricted. The Unix path is compiled but has **not been run** (Windows host).
