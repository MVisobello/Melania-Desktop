# Authenticated retained scene handoff

The wake gate consumes a one-use PAM receipt scoped to the current sleep, lock, seat lease and display topology. It rechecks immutable confirmed SHM content and live geometry before handing the saved scene to the renderer exactly once. A changed layout, stale lease or missing backing cannot return the scene.

This component neither performs a KMS flip nor resumes input. The separate disposable guest check must prove the black frame, the restored frame, input if requested, and deterministic rollback. Labwc and native session readiness are unchanged.
