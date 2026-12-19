# Binary-only spec: packages the staged tree produced by packaging/stage.sh (prefix /usr).
# Built by packaging/make-rpm.sh, which passes: version, stagedir, and optionally rpmrelease.
# Library dependencies are generated automatically from the binary (works on Fedora, openSUSE,
# RHEL and derivatives, whose library package names differ).
%global debug_package %{nil}
%global __os_install_post %{nil}
%global _build_id_links none

Name:           macsuite-finder
Version:        %{version}
Release:        %{?rpmrelease}%{!?rpmrelease:1}
Summary:        File manager with icon, list, column and gallery views
License:        MIT
URL:            https://github.com/jacobpowaza/MacSuite-Finder
Requires:       hicolor-icon-theme
Requires:       ca-certificates
Suggests:       git
Suggests:       gvfs
Suggests:       udisks2
Suggests:       poppler-utils
Suggests:       ffmpegthumbnailer
Suggests:       bubblewrap
Suggests:       xdg-desktop-portal
Suggests:       xdg-utils

%description
Finder is a file manager for Linux desktops (Wayland and X11) with icon, list, column and
gallery views, tabs, tags, Quick Look, fast search, an undoable file-operation queue and the
Trash. Installing it changes no settings: becoming the default file manager and the file
chooser portal are opt-in and reversible.

%prep
# nothing: the files are already built

%build
# nothing

%install
mkdir -p %{buildroot}
cp -a %{stagedir}/. %{buildroot}/

%files
%license /usr/share/licenses/macsuite-finder/LICENSE
%doc /usr/share/doc/macsuite-finder/README.md
%doc /usr/share/doc/macsuite-finder/portal-setup.md
%doc /usr/share/doc/macsuite-finder/portals.conf.example
/usr/bin/macsuite-finder
/usr/bin/macsuite-portal-integration
/usr/lib/systemd/user/macsuite-portal.service
/usr/share/applications/dev.macsuite.Finder.desktop
/usr/share/metainfo/dev.macsuite.Finder.metainfo.xml
/usr/share/dbus-1/services/dev.macsuite.Finder.service
/usr/share/dbus-1/services/org.freedesktop.impl.portal.desktop.macsuite.service
/usr/share/xdg-desktop-portal/portals/macsuite.portal
/usr/share/icons/hicolor/scalable/apps/dev.macsuite.Finder.svg
/usr/share/icons/hicolor/*/apps/dev.macsuite.Finder.png

%changelog
* Fri Dec 18 2026 MacSuite-Finder maintainers <noreply@users.noreply.github.com> - %{version}-%{?rpmrelease}%{!?rpmrelease:1}
- Release packaging from the GitHub release workflow
