# Conventions

- Keep each Rust module focused on one responsibility and preserve public signatures unless a task explicitly changes them.
- Return `Result` with contextual errors; do not panic on user input.
- Validate paths before I/O and use staging, atomic writes, backups, and rollback for mutations.
- Tests live under `tests/` and in module `#[cfg(test)]` units; use temporary directories and local HTTP servers.
- YAML definitions use `apiVersion`/`kind`/`metadata`/`spec`; JSON migration is explicit and tested.
- Release metadata uses `RI_VERSION`, `RI_BUILD_DATE`, and `RI_BUILT_BY`; release-please uses `release-type: rust`.
- Do not treat the generic `AGENTS.md` layout as the actual architecture; trust the current Rust code.
