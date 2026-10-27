# Integrating with IC

The submodule at `upstream/ic` is the unmodified IC baseline. The manifest pins
its full commit ID and hashes the integration inputs. Owned Rust, viewer and
documentation files remain ordinary files in this repository; they are not
committed into the submodule.

`scripts/prepare` checks the pristine submodule, validates the manifest, clones
the pinned revision into `.build/ic`, applies `patches/ic/series` in order and
installs `profiler/` and `overlay/` at their integration destinations. The
profiler appears at `rs/pocket_ic_server/profiling` inside the assembled tree.
The preserved design document is also available there as `profilingic.md`.

```sh
git submodule update --init upstream/ic
scripts/refresh-manifest --check
scripts/prepare
```

Preparation does not fetch or silently select a newer IC revision. An existing
generated tree is accepted only when its receipt and contents match the inputs.
Use `scripts/prepare --force` to discard and recreate that generated tree after
changing inputs. Save any useful edits from `.build/ic` into owned files or
patches first.

## Building and testing

The repository root is a small Cargo workspace containing only the independent
profiler crate. It is distinct from the complete IC workspace in `.build/ic`.
The Rust version is pinned by `rust-toolchain.toml`; the assembled IC tree also
retains its own toolchain files. The original extraction used Rust 1.99.0. The
IC pin declares Bazel 9.2.0 in `.bazelversion`.

The wrappers prepare the checkout before invoking Cargo:

```sh
scripts/build
scripts/build -- --release
scripts/test
scripts/test -- --lib
```

The default commands are `cargo build --locked -p pocket-ic-server` and
`cargo test --locked -p ic-system-profiler`, respectively. Arguments after `--`
are appended. The target directory defaults to `.build/target`; set
`CARGO_TARGET_DIR` to choose another location. Avoid simultaneous builds using
the same target directory. Build and test receipts are written under
`.build/receipts/`.

Complete IC builds require the host tools and native libraries described by
the pinned upstream [build guide](../upstream/ic/README.adoc) and
[Bazel guide](../upstream/ic/bazel/README.md). Upstream recommends Bazelisk and
provides `ci/container/container-run.sh` for its development container. Use those
revision-specific instructions to provision the environment.

The assembled Bazel targets are:

```sh
cd .build/ic
bazel test //rs/pocket_ic_server/profiling/system:system_profiler_test
bazel build //rs/pocket_ic_server:pocket-ic-server
```

These commands describe the checked-in targets, not a claim that a complete
Bazel build has been validated on every host. New dependencies may require
updating IC's Bazel crate index as well as Cargo declarations and lockfiles.
Keep those changes visible in the patch stack. A passing independent Cargo
suite does not exercise the native integration or prove that Bazel's dependency
graph is complete.

## Updating owned source and patches

For changes wholly inside `profiler/`, edit those files directly. For a
profiler-owned file at an IC-native path, edit its counterpart beneath
`overlay/`. Changes to existing upstream files belong in a contextual patch.
Small instrumentation hooks remain in their owning native components rather
than moving those components into this repository.

1. Prepare the current integration and implement the native change in
   `.build/ic` for local development.
2. Save it as an ordinary Git patch against the source state immediately before
   its series entry. Keep only the intended existing upstream paths. Do not
   capture copied profiler files, generated artifacts or overlay additions in
   the patch. When replacing a patch, retain earlier changes that it owns.
3. Review the patch for contextual hunks and narrow scope. Update `series` when
   adding or removing a patch; its order is authoritative.
4. Run `scripts/refresh-manifest`, inspect the changed pins, then run
   `scripts/refresh-manifest --check` and `scripts/prepare --force`.
5. Run independent checks and the affected native tests. Compare the rebuilt
   tree with the intended source, and retain build receipts with results.

A baseline-to-final `git diff HEAD` in `.build/ic` contains the whole applied
stack. Do not append that diff as a new patch after the same changes. For a
small existing file owned by one patch, it can instead be used to replace that
patch's complete baseline-to-final diff after reviewing its path list.

## Trying a newer upstream revision

```sh
scripts/update-upstream NEW_FULL_COMMIT_ID --fetch
```

This probes the candidate and patch applicability without changing the pinned
submodule or manifest. It is a compatibility check, not a completed update.
Review source/API/schema and build-system changes, rebase the contextual patches
in a scratch checkout, then deliberately update the submodule gitlink and
manifest's upstream revision together. Refresh digests and prepare from scratch.
Run the full integration checks available for the affected components before
publishing a new supported pin. Keep the previous pin's measurements associated
with its original binary identities.
