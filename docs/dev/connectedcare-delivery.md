# ConnectedCare delivery

This private `BEWATEC-Berlin/deltaglider-proxy` repository is an internal source
mirror of [`skel84/deltaglider_proxy`](https://github.com/skel84/deltaglider_proxy).
It retains the upstream Git history and `GPL-3.0` license. The imported source
baseline is commit `ebd1c96f50a8b0c65eec313830eeebfe891f8e59`; repository-local
ConnectedCare delivery files are committed on top of that baseline.

## Runtime image authority

For the ConnectedCare `mgmt-cicd` Harbor storage path, the authoritative image
producer is the native Konflux Component PipelineRun. Its immutable OCI
Pipeline bundle is published from
[`build-bundles/deltaglider-proxy-buildkit-pipeline.yaml`](../../build-bundles/deltaglider-proxy-buildkit-pipeline.yaml),
then pinned by digest in the platform Component before it is enabled.

The bundle restores Konflux's trusted source artifact, uses an unprivileged
client for the existing shared BuildKit service, and publishes an immutable
candidate digest to:

```text
harbor.mgmt-cicd.connectedcare.io/runtime-integration/deltaglider-proxy
```

It refuses a different source URL, Dockerfile, context, or output repository
and emits the source URL, source revision, image URL, and image digest as
Pipeline results. Konflux Application/Component metadata and the platform
attestation controls provide the corresponding build audit trail. No mutable
tag is a runtime deployment input.

## Build authorization

The existing organization-owned PaC GitHub App is installed explicitly on this
repository. It is used only for this Component's webhook, trusted-source, and
GitHub check interactions; credentials remain in the managed platform secret
path and are never committed here.

GitHub Actions retains source CI configuration and history. No GitHub Actions
workflow is the intended authority for a new `mgmt-cicd` proxy deployment
artifact. The existing integration-image publisher remains available only while
separately reviewed GHCR consumers depend on it; it must not become the input
to the `mgmt-cicd` Kargo path. Retire that publisher only after each remaining
consumer has an approved replacement and recovery contract.

## Promotion boundary

The platform Kargo project may promote a verified immutable candidate into the
platform-infra GitOps source. That Kargo step does not synchronize Harbor or
change the live access-plane image by itself. The recorded manual Argo CD child
must first be advanced to the reviewed immutable platform-infra revision, then
selectively synchronized under the Harbor recovery gate.

The canonical operator procedures, validation, and rollback boundaries live in
[the platform-infra DeltaGlider access-plane runbook](https://github.com/BEWATEC-Berlin/platform-infra/tree/main/k8s/clusters/mgmt-cicd/deltaglider-access-plane-foundation).
Do not replace the direct-S3 rollback route or the temporary GHCR bridge from
this repository.
