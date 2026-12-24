# Attaching the phone apps to a release

The Windows, Android and iOS workflows all start when a `v*` tag is pushed and may finish in any order. Each `release` job hands its package to `scripts/publish-mobile.sh`, which refuses unless

- the tag is `v` plus the version in the workspace `Cargo.toml`,
- the folder holds exactly one `kratos-*.apk` or `kratos-*.ipa`,
- its `.sha256` file is there and matches.

It creates the release when this job is the first one, as a prerelease: `releases/latest` keeps pointing
at the old version until the Windows job has uploaded its files. It never touches the release notes: the
Windows job writes those from `CHANGELOG.md` and would overwrite anything appended. What a user must
know about a phone package belongs in `packaging/windows/verify-download.md`, the footer of every
release.

## The job, in both workflows

The last steps of each `release` job. `<artifact>` is `kratos-android` or
`kratos-ios`.

```yaml
    permissions:
      contents: write
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with:
          persist-credentials: false
      - uses: actions/download-artifact@9000827ccba6bdab643e8b6fd33ac0654aef8333 # v8.0.2
        with:
          name: <artifact>
          path: dist
      - name: Attach to the release
        env:
          GH_TOKEN: ${{ github.token }}
          GH_REPO: ${{ github.repository }}
          TAG: ${{ github.ref_name }}
        run: bash scripts/publish-mobile.sh "$TAG" dist
```

To test the same path before a release, run it with `--dry-run` right after the package is built: it
checks everything and uploads nothing. The build jobs work in `mobile/android` and `mobile/ios`, so the
step needs the repository root:

```yaml
      - name: Would this package be released?
        working-directory: .
        run: bash scripts/publish-mobile.sh --dry-run "" mobile/android/dist
```

A tag run must never be cancelled half-way, so `concurrency.cancel-in-progress` has to be
`${{ !startsWith(github.ref, 'refs/tags/') }}`, not `true`.
