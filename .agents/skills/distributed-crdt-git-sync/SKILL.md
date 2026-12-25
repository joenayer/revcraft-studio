---
name: distributed-crdt-git-sync
description: Delta-state CRDTs, Hybrid Logical Clocks, causal stability barrier tombstone GC, atomic Git-ref CAS (git update-ref), packfile/reflog hygiene, and multi-discipline BIM conflict semantics.
---
# Distributed CRDT & Git-Ref BIM Worksharing

Use this skill when implementing, auditing, or extending RevCraft's decentralized Git-native BIM worksharing (`refs/revcraft/worksets/*`).

## 1. Delta-State CRDT ($\delta$-CRDT) Foundations
- State lives in a join-semilattice $(S, \sqcup)$ with bottom $\bot$; merge $\sqcup$ MUST be provably **commutative**, **associative**, and **idempotent** (unit-tested on all permutations).
- **Hybrid Logical Clock (HLC)**: `(physical_ms, logical_counter, peer_id)` provides a strict total order resilient to bounded clock skew without a central coordinator.
- **Delta-interval shipping**: Ship incremental delta-groups $\Delta_i^{a,b}$ instead of full snapshots when syncing frequently; track per-peer acknowledgment vector $A[j]$ for causal consistency.

## 2. Causal Stability Barrier & Safe Tombstone GC
- Deletions are stored as tombstones (`Option<Value> = None`) stamped with HLC dot `(peer_id, seq)`.
- **Causal Stability Barrier**: A tombstone at dot $(i, c)$ is causally stable iff $\forall j \in \text{ActivePeers}: A[j][i] \ge c$.
- **Rule**: NEVER garbage-collect tombstones or squash delta chains before crossing the causal stability barrier; otherwise offline peers reconnecting with older states will resurrect deleted BIM elements.

## 3. Atomic Git-Ref CAS & Repository Hygiene
- Store each peer's head under `refs/revcraft/worksets/<peer>` pointing to a content-addressed Git blob/commit.
- **Atomic Compare-and-Swap (CAS)**: Always mutate refs via `git update-ref <ref> <new_oid> <old_oid>` (passing `0000000000000000000000000000000000000000` for creation). On CAS failure, re-read the ref, join $X \leftarrow X \sqcup \Delta$, write a new object, and retry.
- **Multi-ref atomicity**: Use `git update-ref --stdin -z` with `start`/`prepare`/`commit` when updating multiple refs in one transaction.
- **Reflog & GC hygiene**: High-churn CRDT refs can bloat packfiles if kept for 90 days. Scope short reflog expiry (`gc."refs/revcraft/*".reflogExpireUnreachable "3 days"`) or `--no-create-reflog`, and never run `git gc --prune=now` while concurrent writers are active.

## 4. Multi-Discipline BIM Conflict Semantics
- **Soft-Lock Worksets**: Advisory workset ownership (`claim` / `relinquish`) reduces concurrent edits on the same discipline while remaining 100% offline-available.
- **Scalar Parameter Edits**: Merge via deterministic LWW-Register keyed by `(hlc, peer_id)`.
- **Geometric Clash Escalation**: Never silently discard a conflicting 3D geometry edit across disciplines (e.g. Structural beam vs. MEP duct). Record both states in an explicit conflict/clash report (`MergeReport.conflicts`) and trigger 3D OBB/SAT clash detection for human/agent resolution.
