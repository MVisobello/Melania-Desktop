#!/usr/bin/env python3
"""Build Melania Fluent Light/Dark/Mixed themes with full freedesktop coverage.

By default read the Flat Remix *name-only inventories* already tracked in the
Melania repository. For standalone release reconstruction, --reference-tar
accepts a previously built Melania pack and reads only its member path names.
No third-party SVG or PNG is imported into the final theme.
"""
from __future__ import annotations
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import tarfile
import xml.etree.ElementTree as ET
from melania_fluent_artwork import artwork,CORE,REVERSE,FOLDER_PALETTES,recolor_yellow_folder
from melania_fluent_settings_icons import artwork as settings_artwork, NAMES as SETTINGS_NAMES
from melania_shell_symbolic_icons import artwork as shell_artwork, SIDEBAR, TRAY, WIDGETS, FILES_TOOLBAR_NAMES

ROOT=Path(__file__).resolve().parents[1]
COVERAGE=ROOT/'branding'/'coverage'
THEMES=('Melania-Fluent-Light','Melania-Fluent-Dark','Melania-Fluent-Light-on-Dark-Panel')
CONTEXTS=('actions','apps','animations','categories','devices','emblems','mimetypes','panel','places','status')
LABELS={'actions':'Actions','apps':'Applications','animations':'Animations','categories':'Categories',
        'devices':'Devices','emblems':'Emblems','mimetypes':'MimeTypes','panel':'Status','places':'Places','status':'Status'}

def paths_from_inventory()->list[str]:
    d=COVERAGE/'reference-dark-paths.txt';l=COVERAGE/'reference-light-paths.txt'
    if not d.is_file() or not l.is_file():
        raise FileNotFoundError(f'Missing name-only manifests in {COVERAGE}')
    return sorted(set(x.strip() for p in (d,l) for x in p.read_text(encoding='utf8').splitlines()
                      if x.strip() and not x.startswith('#')))

def paths_from_archive(file:Path)->list[str]:
    result=set()
    with tarfile.open(file,'r:*') as archive:
        for member in archive:
            p=member.name.removeprefix('./')
            prefix='Melania-Dark/'
            if p.startswith(prefix) and p.endswith('.svg') and '/_melania-assets/' not in p:
                result.add(p[len(prefix):])
    return sorted(result)

def validate_name(path:str):
    p=Path(path)
    if p.is_absolute() or '..' in p.parts or len(p.parts)<2 or p.parts[0] not in CONTEXTS or p.suffix.lower() != '.svg':
        raise ValueError(f'Invalid freedesktop icon path: {path}')

def size_from_path(path:str)->int:
    for part in Path(path).parts[:-1]:
        m=re.fullmatch(r'(\d+)(?:x\d+)?',part)
        if m:return int(m.group(1))
    return 96

def _symlink(path:Path,target:Path):
    path.parent.mkdir(parents=True,exist_ok=True)
    path.symlink_to(os.path.relpath(target,path.parent))

def _theme_index(title:str, paths:set[str], inherits='Adwaita,hicolor')->str:
    dirs=sorted({str(Path(p).parent) for p in paths})
    result=['[Icon Theme]',f'Name={title}',f'Name[it]={title}',
            'Comment=Original Melania Fluent icons, compatible with the freedesktop icon-name inventory',
            f'Inherits={inherits}','Example=folder','DesktopDefault=48','ToolbarDefault=24',
            'PanelDefault=24',f'Directories={",".join(dirs)}','']
    for directory in dirs:
        size=size_from_path(directory+'/index.svg')
        scalable=(size==96 or 'symbolic' in directory or '/' not in directory)
        result.extend([f'[{directory}]',f'Context={LABELS[directory.split("/")[0]]}',
                       f'Size={16 if scalable else size}',f'Type={"Scalable" if scalable else "Fixed"}'])
        if scalable:result.extend(['MinSize=16','MaxSize=512'])
        result.append('')
    return '\n'.join(result)

def core_app_icon(name:str, category:str, variant:str, size:int)->str|None:
    """Small, self-contained Fluent app drawings safe for GTK/librsvg.

    These two app IDs have exact theme icons, not generic Adwaita/Cairo
    stand-ins. Use only standard SVG fills and strokes: the full-color
    app icons must remain legible over Start's pale background, without
    expensive raster-in-SVG decoding or filter/shadow pipelines at boot.
    """
    if category != 'apps': return None
    header='<svg xmlns="http://www.w3.org/2000/svg" width="96" height="96" viewBox="0 0 96 96">'
    if name == 'org.melaniadesktop.Files':
        return (header+
          '<path d="M9 29q0-8 8-8h25l10 9h27q8 0 8 8v35q0 8-8 8H17q-8 0-8-8Z" fill="#2477B9"/>'
          '<path d="M12 39q0-6 6-6h59q7 0 7 7v30q0 8-8 8H19q-7 0-7-7Z" fill="#55BDF2"/>'
          '<path d="M19 39h55q4 0 4 4v3H18v-3q0-4 1-4Z" fill="#9BDEFC"/>'
          '<path d="M22 54h51" stroke="#DDF6FF" stroke-width="3" stroke-linecap="round" opacity=".8"/>'
          '</svg>')
    if name == 'org.melaniadesktop.Settings':
        # Eight broad teeth, robust at 16–27 px with no CSS masks or SVG filters.
        return (header+
          '<path d="M39 7h18l3 12 10 5 11-5 10 16-9 9v10l9 9-10 16-11-5-10 5-3 12H39l-3-12-10-5-11 5L5 63l9-9V44l-9-9 10-16 11 5 10-5Z" fill="#648AA7"/>'
          '<circle cx="48" cy="49" r="24" fill="#9FC3DD"/>'
          '<circle cx="48" cy="49" r="12" fill="#EFF8FF"/>'
          '<circle cx="48" cy="49" r="6" fill="#608EBA"/>'
          '</svg>')
    return None


def original_melania_logo() -> str:
    """The exact approved vector, never a generated generic application mark."""
    source = ROOT / 'branding' / 'icons' / 'melania-symbol.svg'
    return source.read_text(encoding='utf8')

def approved_ui_icon(name: str, category: str) -> str | None:
    """Use Maurizio's exact approved SVGs; no palette transform or recreation."""
    if category == "apps" and name in ("melania", "melania-start", "start-here"):
        asset = "melania-start"
    elif category == "places" and name in ("folder-desktop", "user-desktop", "desktop"):
        asset = "folder-desktop"
    elif category == "places" and name in ("folder-archive", "folder-archivio"):
        asset = "folder-archive"
    else:
        return None
    return (ROOT / "branding/icons/approved" / f"{asset}.svg").read_text(encoding="utf8")

def folder_overlays(dest:Path, paths:list[str])->dict:
    # Use a sparse freedesktop child theme. All unmodified names, including
    # both Recycle Bin states and symbolic sidebar glyphs, are inherited.
    stats={}
    for theme in THEMES:
        baseline=dest/theme
        candidates={}
        for path in paths:
            p=Path(path)
            if p.parts[0]!='places' or 'symbolic' in p.parts or p.stem.endswith('-symbolic'):
                continue
            candidates[path]=(baseline/path).read_text(encoding='utf8')
        for palette, (label, _) in FOLDER_PALETTES.items():
            name=f'{theme}-folders-{palette}'
            folder=dest/name
            overrides=set()
            for path, svg in candidates.items():
                changed=recolor_yellow_folder(svg,palette)
                if changed is None:
                    continue
                overrides.add(path)
                asset=folder/'_melania-assets'/(hashlib.sha256(changed.encode()).hexdigest()[:30]+'.svg')
                if not asset.exists():
                    asset.parent.mkdir(parents=True,exist_ok=True)
                    asset.write_text(changed,encoding='utf8')
                _symlink(folder/path,asset)
            if 'places/scalable/folder.svg' in paths and 'places/scalable/folder.svg' not in overrides:
                raise AssertionError(f'No generic folder override for {name}')
            if not overrides:
                continue
            (folder/'index.theme').write_text(_theme_index(
                f'{theme.replace("-", " ")} · Cartelle: {label}',overrides,theme),encoding='utf8')
            stats[name]=len(overrides)
    return stats


# App identifiers are not fallback drawing requests. Apps install their own
# icons (including Flatpak, Snap, deb and AppImage desktop-entry icon paths).
# Do not hide them behind theme-generated browser clones or monograms.
# Retain the shell's standard semantic names, never third-party product IDs.
GENERIC_APP_PREFIXES = ('applications-', 'preferences-', 'accessories-',
                        'utilities-', 'system-', 'x-office-', 'help-',
                        'org.melaniadesktop.', 'melania-')
GENERIC_APP_NAMES = frozenset((
    'melania', 'start-here', 'distributor-logo', 'web-browser',
    'internet-web-browser', 'internet-mail', 'email', 'mail-client',
    'file-manager', 'folder-manager', 'image-viewer', 'text-editor',
    'calculator', 'calendar', 'terminal', 'office', 'document-viewer',
    'document-open-recent', 'application-x-executable', 'application-default-icon',
    'application-default-symbolic', 'application-pdf', 'view-grid', 'starred',
    'avatar-default', 'dialog-question', 'dialog-information', 'dialog-error',
    'dialog-warning', 'dialog-password',
)) | frozenset(name for _, name, context in CORE if context == 'apps') | frozenset(SETTINGS_NAMES) | frozenset(SIDEBAR) | frozenset(TRAY) | frozenset(WIDGETS)

def is_generic_app_name(name: str) -> bool:
    base = name.removesuffix('-symbolic')
    return name in GENERIC_APP_NAMES or base in GENERIC_APP_NAMES or base.startswith(GENERIC_APP_PREFIXES)

def split_app_icon_paths(paths: set[str]) -> tuple[set[str], set[str]]:
    """Account for every name, without shipping fake application artwork."""
    app_specific = {Path(p).stem for p in paths if Path(p).parts[0]=='apps'
                    and not is_generic_app_name(Path(p).stem)}
    delegated = {p for p in paths if Path(p).parts[0] in ('apps', 'panel')
                 and Path(p).stem in app_specific}
    return paths - delegated, delegated

def build(dest:Path, paths:list[str], extra_sizes:bool=True, colors:bool=True)->dict:
    for path in paths:validate_name(path)
    unique=set(paths)
    # Additional real-sized paths of essential Melania metaphors, not generic
    # stand-ins. These are freedesktop compliant and remain independent SVGs.
    if extra_sizes:
        for _label, name, context in CORE:
            for size in (16,24,32,48,64,96,128,256):
                unique.add(f'{context}/{size}x{size}/{name}.svg')
    for category, names in (("apps", ("melania", "melania-start", "start-here", "melania-classic", "melania-start-favorites")),
                            ("places", ("folder-desktop", "user-desktop", "folder-archive", "folder-archivio"))):
        for name in names:
            for size in ("scalable", "16x16", "24x24", "32x32", "48x48", "64x64", "96x96", "128x128", "256x256"):
                unique.add(f"{category}/{size}/{name}.svg")
    # Project folders are used explicitly by Files and the desktop surface.
    unique.add('places/scalable/folder-projects.svg')
    # Exact GTK application IDs must exist as real theme entries. Without
    # these names, Start and pinned Files/Settings show missing-image tiles.
    for app_name in ("melania", "start-here", "distributor-logo", "org.melaniadesktop.Preview",
                     "org.melaniadesktop.Files", "org.melaniadesktop.Settings",
                     "preferences-system-notifications-symbolic"):
        unique.add(f"apps/scalable/{app_name}.svg")
    # Guarantee every exact symbolic name used by the sidebar and taskbar.
    for name in SIDEBAR:
        for size in ("scalable", "16x16", "24x24"):
            unique.add(f"places/{size}/{name}.svg")
    for name in TRAY:
        for size in ("scalable", "16x16", "24x24"):
            unique.add(f"status/{size}/{name}.svg")
    for name in (*WIDGETS, *FILES_TOOLBAR_NAMES):
        for size in ("scalable", "16x16", "24x24"):
            unique.add(f"actions/{size}/{name}.svg")
    generated, delegated=split_app_icon_paths(unique)
    paths=sorted(generated)
    if dest.exists():
        raise FileExistsError(f'Output already exists; remove knowingly: {dest}')
    light,dark,mixed=[dest/x for x in THEMES]
    for base in (light,dark,mixed):base.mkdir(parents=True,exist_ok=True)
    known_assets={}
    stats={'paths_per_theme':len(paths),'reference_paths':len(unique),
           'delegated_application_paths':len(delegated),
           'curated_families':len(CORE),'asset_files':0,'light_shared':0}
    for variant,root in (('dark',dark),('light',light)):
        for path in paths:
            p=Path(path);category=p.parts[0];name=p.stem
            # Color illustrations identical across Light/Dark; only system
            # glyphs and statuses change stroke color, including symbolic forms.
            contrast=(category in ('actions','emblems','panel','status','animations')
                      or name.endswith('-symbolic') or 'symbolic' in p.parts)
            if variant=='light' and not contrast:
                _symlink(root/path,dark/path)
                stats['light_shared']+=1
                continue
            size=size_from_path(path)
            design=('dark' if variant=='dark' else 'light')
            if not contrast:design='color'
            key=(category,name,design,'compact' if size<=24 else 'full')
            if key not in known_assets:
                svg=(approved_ui_icon(name, category) or
                     (original_melania_logo() if category == 'apps' and name in
                      ('melania-classic','distributor-logo','org.melaniadesktop.Preview') else None) or
                     core_app_icon(name,category,'dark' if variant=='dark' else 'light',size)
                     or shell_artwork(name,category,'dark' if variant=='dark' else 'light',size)
                     or settings_artwork(name,category,'dark' if variant=='dark' else 'light',size)
                     or artwork(name,category,'dark' if variant=='dark' else 'light',size))
                ET.fromstring(svg)
                digest=hashlib.sha256(svg.encode('utf8')).hexdigest()
                asset=root/'_melania-assets'/f'{digest[:30]}.svg'
                if not asset.exists():
                    asset.parent.mkdir(exist_ok=True)
                    asset.write_text(svg,encoding='utf8')
                    stats['asset_files']+=1
                known_assets[key]=asset
            _symlink(root/path,known_assets[key])
    # Inter-theme relative symlinks remain valid only when installed together.
    for category in CONTEXTS:
        source=dark if category in ('panel','status','animations') else light
        _symlink(mixed/category,source/category)
    for directory,title in ((dark,'Melania Fluent Dark'),(light,'Melania Fluent Light'),
                            (mixed,'Melania Fluent Light on Dark Panel')):
        (directory/'index.theme').write_text(_theme_index(title,set(paths)),encoding='utf8')
    # Every required name resolves in all variants, including symlinked dirs.
    for folder in (dark,light,mixed):
        missing=[path for path in paths if not (folder/path).is_file()]
        if missing:raise AssertionError(f'{folder.name}: {len(missing)} broken names; first: {missing[:8]}')
    stats['folder_overlays']=folder_overlays(dest,paths) if colors else {}
    # Exact accounting, including intentionally absent vendor identifiers.
    # The source inventories are preserved; GTK resolves the latter through
    # the installed application, Adwaita/hicolor or an absolute desktop icon.
    assert len(paths) + len(delegated) == len(unique)
    for folder in (dark,light,mixed):
        if any((folder/path).exists() for path in delegated):
            raise AssertionError(f'{folder.name}: third-party icon shadowed')
    (dest/'APPLICATION-ICON-DELEGATION.txt').write_text('\n'.join(sorted(delegated))+'\n',encoding='utf8')
    stats['verified']=True
    stats['themes']=[x.name for x in (light,dark,mixed)]
    (dest/'BUILD-REPORT.json').write_text(json.dumps(stats,ensure_ascii=False,indent=2)+'\n',encoding='utf8')
    return stats

if __name__=='__main__':
    ap=argparse.ArgumentParser()
    ap.add_argument('--reference-tar',type=Path,default=None)
    ap.add_argument('--output',type=Path,default=ROOT/'dist'/'melania-fluent-icons')
    ap.add_argument('--without-extra-sizes',action='store_true')
    args=ap.parse_args()
    result=build(args.output.resolve(),paths_from_archive(args.reference_tar) if args.reference_tar else paths_from_inventory(),
                 extra_sizes=not args.without_extra_sizes)
    print(json.dumps(result,indent=2,ensure_ascii=False))
