{
// Text contracts of the public 0.5 documentation; surrounding native checks cover assets/links/TOML.
let version_line = source_version.rsplit_once('.').map_or(source_version, |(line, _)| line);
let linux_asset = format!("Narwhal_3D-{source_version}-x86_64.AppImage");
let setup_asset = format!("Narwhal_3D-{source_version}-Windows-x86_64-Setup.exe");
let zip_asset = format!("Narwhal_3D-{source_version}-Windows-x86_64.zip");
out.check(readme.lines().count() < 150,"README remains a short landing page (under 150 lines)");
out.check(has(&readme,"[GPL-3.0-or-later](LICENSE)") && has(&readme,"alt=\"License: GPL-3.0-or-later\""),"README identifies the project GPL license in its badge and licence section");
out.check(rx("(?i)early\\s+(?:preview|prerelease|pre-release)",&readme),"README warns that the application is an early preview");
out.check(landing_line == version_line,format!("README download button names the current release line v{version_line}"));
out.check(has(&readme_links,"https://github.com/ContributionRich/Narwhal3D/releases/latest") && !readme_links.iter().any(|link| has(link,"/releases/download/") || has(link,"/releases/tag/")),"README downloads point at the latest release, never a pinned (retired) asset or tag");
out.check(!readme_links.iter().any(|link| link.to_ascii_lowercase().ends_with(".dmg")) && rx("(?i)macos[^\\n]*experimental",&readme),"README marks macOS experimental and links no disk image");
out.check(has(&readme_links,"docs/windows-build.md") && has(&readme_links,"docs/macos-build.md"),"README links the Windows and macOS notes");
out.check(has(&readme,"Setup.exe") && has(&readme,"Narwhal3D.cmd") && has(&readme,".sha256"),"README explains the Windows installer, portable ZIP and checksums");
out.check(!has(&readme_images,"docs/readme-command-loft.gif") && README_SCREENSHOTS.iter().all(|i| has(&readme_images,*i) || has(&readme,&format!("src=\"{i}\""))),"README embeds the 0.5 screenshots rather than the old command GIF");
out.check(image_data.len() == 3 && image_data[0].1 != image_data[1].1 && image_data[1].1 != image_data[2].1 && image_data[0].1 != image_data[2].1,"README screenshots are three different images");
for link in ["../STATUS.md","../COMPATIBILITY.md","../ROADMAP.md","gaps.md","../CONTRIBUTING.md","../SUPPORT.md","../SECURITY.md","windows-build.md","macos-build.md"] {
out.check(has(&union(&reference_links,&reference_images),link),format!("technical reference links {}",link));
}
out.check(has(&technical_reference,"extremely early prerelease"),"technical reference keeps the early-prerelease warning");
out.check((["document geometry separate from viewport tessellation","Triangles generated for shaded display","STEP export refuses"]).iter().all(|term| has(&technical_reference,term)),"technical reference retains exact-geometry guarantees");
out.check((["GPL-3.0-or-later","THIRD_PARTY_NOTICES"]).iter().all(|term| has(&technical_reference,term)),"technical reference retains project and third-party license information");
out.check(has(&status,&format!("Version {version_line} is")) && (["AppImage","installer and portable ZIP","experimental","not code-signed","Not implemented"]).iter().all(|t| has(&status,t)),"STATUS names the release line, every platform package and its limits");
out.check(has(&changelog,&format!("\n## {source_version}\n")) && has(&changelog,&format!("{version_line} is a fresh start")) && has(&release_notes,&format!("does not update itself to {version_line}")),"changelog opens with the current release and its upgrade note");
out.check(has(&changelog,"## 0.4.15 — 2026-11-28\n") && !has(&changelog,"/releases/tag/v0.4") && !has(&changelog,"/releases/download/v0.4"),"changelog keeps 0.4.x history without links to retired releases");
out.check([&linux_asset,&setup_asset,&zip_asset].iter().all(|a| has(&notes,a.as_str())) && has(&notes,".sha256") && has(&notes,"not code-signed") && has(&notes,&format!("will not update itself to {version_line}")),format!("{release_notes_path} names the updater-matched assets, checksums and limits"));
out.check(has(&releasing,"Narwhal_3D-VERSION-Windows-x86_64-Setup.exe") && has(&releasing,"Narwhal_3D-VERSION-Windows-x86_64.zip") && !has(&releasing,"-exact.zip") && !has(&releasing,"-exact-Setup.exe"),"release procedure uses the asset names the updater matches");
out.check(has(&packaging,"exact,dialogs") && has(&packaging,"GLIBC 2.35") && has(&packaging,"RELEASING.md"),"packaging guide pins the release host features and the glibc ceiling");
out.check(has(&windows_guide,"Setup.exe") && has(&windows_guide,"Narwhal3D.cmd") && has(&windows_guide,"exact,dialogs") && has(&windows_guide,"not code-signed"),"Windows guide covers installer, portable ZIP, release host and signing");
out.check(has(&macos_guide,"experimental") && has(&macos_guide,"ad-hoc") && has(&macos_guide,"not ours to redistribute"),"macOS guide is experimental, ad-hoc signed and keeps the SDK private");
for (name,text) in [("README",readme.as_str()),("STATUS",status.as_str()),("technical reference",technical_reference.as_str()),("packaging guide",packaging.as_str()),("release procedure",releasing.as_str()),("Windows guide",windows_guide.as_str()),("release notes",notes.as_str())] {
out.check(!rx("(?i)\\bblender\\b|frozen on the `?0\\.4",text),format!("{name} describes the native app, not the retired 0.4 runtime or version cap"));
}
out.check(((1..11).collect::<Vec<_>>()).iter().all(|phase| has(&roadmap,format!("## Phase {} ",phase))),"the outcome roadmap contains all ten ordered phases");
out.check(has(&roadmap,"Stable-release gates") && has(&roadmap,"Exact manufacturing geometry"),"the roadmap pins release and manufacturing-geometry gates");
out.check((["Complete","Partial","Missing","Deferred"]).iter().all(|term| has(&gaps,term)),"the gaps inventory defines honest status categories");
out.check((["Curve creation","Surface creation and editing","Solids and B-rep topology","Mesh domain","SubD domain","Drafting and layouts","UI and accessibility","Performance and reliability","Import, export, and print","Platform and packaging"]).iter().all(|section| has(&gaps,section)),"the gaps inventory spans the full product scope");
out.check((["bug.yml","command.yml","ui.yml","performance.yml","import-export.yml","feature.yml","config.yml"]).iter().all(|p|form_names.contains(*p)),"focused GitHub issue forms and template configuration are present");
out.check((cross_platform_forms).iter().all(|name| has(&form_text[*name],"AppImage") && has(&form_text[*name],"Windows portable ZIP")),"runtime issue forms accept Linux, Windows, and source reports");
}
