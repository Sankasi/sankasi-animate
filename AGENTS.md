# Animate — workspace map

The crates, by layer (L0 is the lowest; a crate depends only on lower layers;
the shell `anicraft` in `src/` is L5). Enforced by `src/architecture_tests.rs`.

```
crates/geom L0
crates/xml L0
crates/plugins L0
crates/audio L0
crates/actions L0
crates/guide L0
crates/flamedia L0
crates/doc L1
crates/text L1
crates/render L2
crates/xfl L2
crates/svg L2
crates/fla L2
crates/lottie L2
crates/engine L3
crates/gpu L3
crates/cli L4
```

Rules of the house:

- The app's menus stand in the Sankasi top bar; the window has one title bar.
- No upstream login, account, updater, reporting or links in the app.
- Wayland only. No builds on the builder's PC: GitHub Actions builds the .deb.
- Licence and NOTICE files of the upstream stay.
