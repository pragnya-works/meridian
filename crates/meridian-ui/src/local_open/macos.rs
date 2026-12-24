use super::{
    AppKind, FINDER, KNOWN, LocalApp, LocalApps, arrange, fallback_name, known, reveal_app,
    runs_documents,
};
use egui::ColorImage;
use objc2::rc::autoreleasepool;
use objc2_app_kit::NSWorkspace;
use objc2_foundation::{NSBundle, NSString, NSURL};
use std::collections::HashSet;
use std::path::Path;

pub(super) fn discover(path: &Path) -> Result<LocalApps, String> {
    autoreleasepool(|_| {
        let workspace = NSWorkspace::sharedWorkspace();
        let url = NSURL::from_file_path(path)
            .ok_or_else(|| "The file path isn't valid on this Mac.".to_owned())?;
        let default_path = workspace
            .URLForApplicationToOpenURL(&url)
            .and_then(|url| url.to_file_path());
        let mut seen = HashSet::new();
        let mut apps = Vec::new();

        if let Some(default) = &default_path
            && let Some(default_url) = NSURL::from_file_path(default)
            && let Some(app) = app(&workspace, &default_url)
            && seen.insert(app.id.clone())
        {
            apps.push(app);
        }

        let urls = workspace.URLsForApplicationsToOpenURL(&url);
        for index in 0..urls.count() {
            if let Some(app) = app(&workspace, &urls.objectAtIndex(index))
                && seen.insert(app.id.clone())
            {
                apps.push(app);
            }
        }

        for known in KNOWN {
            if seen.contains(known.bundle) {
                continue;
            }
            let identifier = NSString::from_str(known.bundle);
            if let Some(app_url) = workspace.URLForApplicationWithBundleIdentifier(&identifier)
                && let Some(app) = app(&workspace, &app_url)
                && seen.insert(app.id.clone())
            {
                apps.push(app);
            }
        }

        let (finder, finder_icon) = installed(&workspace, FINDER).unzip();
        apps.push(reveal_app(finder_icon.flatten(), finder));
        Ok(arrange(apps, default_path.as_deref()))
    })
}

fn installed(
    workspace: &NSWorkspace,
    bundle: &str,
) -> Option<(std::path::PathBuf, Option<ColorImage>)> {
    let path = workspace
        .URLForApplicationWithBundleIdentifier(&NSString::from_str(bundle))?
        .to_file_path()?;
    let icon = path.to_str().and_then(|path| icon(workspace, path));
    Some((path, icon))
}

pub(super) fn native(bundle: &str) -> Option<(std::path::PathBuf, Option<ColorImage>)> {
    autoreleasepool(|_| installed(&NSWorkspace::sharedWorkspace(), bundle))
}

fn app(workspace: &NSWorkspace, app_url: &NSURL) -> Option<LocalApp> {
    let app_path = app_url.to_file_path()?;
    if app_path
        .components()
        .any(|component| component.as_os_str() == ".Trash")
    {
        return None;
    }
    let bundle = NSBundle::bundleWithURL(app_url);
    let bundle_id = bundle
        .as_ref()
        .and_then(|bundle| bundle.bundleIdentifier())
        .map(|identifier| identifier.to_string());
    if runs_documents(bundle_id.as_deref())
        || bundle_id
            .as_deref()
            .is_some_and(|id| id.eq_ignore_ascii_case(FINDER))
    {
        return None;
    }
    let id = bundle_id
        .clone()
        .unwrap_or_else(|| app_path.display().to_string());
    let known = known(bundle_id.as_deref());
    let name = bundle
        .as_ref()
        .and_then(|bundle| display_name(bundle))
        .or_else(|| {
            app_path
                .file_stem()
                .map(|stem| super::clean_name(&stem.to_string_lossy()))
                .filter(|name| !name.is_empty())
        })
        .unwrap_or_else(|| fallback_name(&id));
    let icon = app_path.to_str().and_then(|path| icon(workspace, path));
    Some(LocalApp {
        id,
        name,
        bundle_id,
        app_path: Some(app_path),
        executables: known.map_or(&[], |known| known.executables),
        goto: known.is_some_and(|known| known.goto),
        kind: known.map_or(AppKind::App, |known| AppKind::Ide { agent: known.agent }),
        icon,
    })
}

fn display_name(bundle: &NSBundle) -> Option<String> {
    ["CFBundleDisplayName", "CFBundleName"]
        .iter()
        .find_map(|key| {
            bundle
                .objectForInfoDictionaryKey(&NSString::from_str(key))
                .and_then(|object| object.downcast::<NSString>().ok())
                .map(|name| super::clean_name(&name.to_string()))
                .filter(|name| !name.is_empty())
        })
}

fn icon(workspace: &NSWorkspace, path: &str) -> Option<ColorImage> {
    use objc2_core_graphics::{CGContext, CGImage};

    let image = workspace.iconForFile(&NSString::from_str(path));
    // SAFETY: the icon object is valid, a null proposed-rect pointer requests the native
    // representation, and passing no context or hints mutates no caller-owned memory.
    let cg =
        unsafe { image.CGImageForProposedRect_context_hints(std::ptr::null_mut(), None, None) }?;
    let width = CGImage::width(Some(&cg));
    let height = CGImage::height(Some(&cg));
    if width == 0 || height == 0 {
        return None;
    }
    let scale = (64.0 / width.max(height) as f64).min(1.0);
    let width = (width as f64 * scale).round().max(1.0) as usize;
    let height = (height as f64 * scale).round().max(1.0) as usize;
    crate::preview::macos::raster(width, height, |context, rect| {
        CGContext::draw_image(Some(context), rect, Some(&cg));
    })
}
