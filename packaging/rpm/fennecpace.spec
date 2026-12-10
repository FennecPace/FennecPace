# Packages already built FennecPace release binaries for Fedora and compatible distributions;
# it does not compile. Built by packaging/rpm/build-rpm.sh, which puts the input files into the
# source directory and defines pkg_version (from packaging/version.sh) and pkg_date.

%{!?pkg_version: %{error: define pkg_version, see packaging/rpm/build-rpm.sh}}
%{!?pkg_date: %global pkg_date %(date -u '+%a %b %d %Y')}

# Prebuilt binaries: no debuginfo package, no build-id links.
%global debug_package %{nil}
%global _build_id_links none

Name:           fennecpace
Version:        %{pkg_version}
Release:        1
Summary:        Control FTMS treadmills over Bluetooth
License:        GPL-3.0-or-later
URL:            https://github.com/Dardrai/FennecPace
ExclusiveArch:  x86_64

Source0:        fennecpace
Source1:        fennecpace-scan
Source2:        fennecpace-dev
Source3:        fennecpace.desktop
Source4:        fennecpace.svg
Source5:        LICENSE
Source6:        icons.tar

BuildRequires:  binutils
BuildRequires:  desktop-file-utils

# Linked libraries (glibc with its minimum symbol version, libgcc_s, libdbus-1, libfontconfig,
# libasound for the cue sounds)
# are found by rpm's automatic dependency generator. These are loaded with dlopen by the UI
# toolkit and are invisible to it: Wayland, xkbcommon, X11 and EGL / OpenGL.
Requires:       libwayland-client%{?_isa}
Requires:       libwayland-egl%{?_isa}
Requires:       libxkbcommon%{?_isa}
Requires:       libxkbcommon-x11%{?_isa}
Requires:       libX11%{?_isa}
Requires:       libX11-xcb%{?_isa}
Requires:       libXcursor%{?_isa}
Requires:       libXi%{?_isa}
Requires:       libXrender%{?_isa}
Requires:       libglvnd-egl%{?_isa}
Requires:       libglvnd-glx%{?_isa}
Requires:       hicolor-icon-theme
Recommends:     bluez

%description
FennecPace controls treadmills that implement the Bluetooth Fitness Machine
Service (FTMS). It is in early development.

The package contains the desktop app (fennecpace), a tool that inspects a
fitness machine and writes a JSON report (fennecpace-scan) and a developer
console (fennecpace-dev). All three include a simulated treadmill, so they
can be tried without a machine. Bluetooth needs BlueZ.

%prep
%setup -q -c -T
tar -xf %{SOURCE6}

%install
install -Dpm 0755 %{SOURCE0} %{buildroot}%{_bindir}/fennecpace
install -Dpm 0755 %{SOURCE1} %{buildroot}%{_bindir}/fennecpace-scan
install -Dpm 0755 %{SOURCE2} %{buildroot}%{_bindir}/fennecpace-dev
# The release profile keeps symbol names; strip them as for any packaged binary.
strip --strip-unneeded %{buildroot}%{_bindir}/fennecpace %{buildroot}%{_bindir}/fennecpace-scan \
  %{buildroot}%{_bindir}/fennecpace-dev
install -Dpm 0644 %{SOURCE3} %{buildroot}%{_datadir}/applications/fennecpace.desktop
install -Dpm 0644 %{SOURCE4} %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/fennecpace.svg
for dir in hicolor/*x*; do
  install -Dpm 0644 "$dir/fennecpace.png" \
    "%{buildroot}%{_datadir}/icons/hicolor/${dir#hicolor/}/apps/fennecpace.png"
done
install -pm 0644 %{SOURCE5} LICENSE

%check
desktop-file-validate %{buildroot}%{_datadir}/applications/fennecpace.desktop

%files
%license LICENSE
%{_bindir}/fennecpace
%{_bindir}/fennecpace-scan
%{_bindir}/fennecpace-dev
%{_datadir}/applications/fennecpace.desktop
%{_datadir}/icons/hicolor/*/apps/fennecpace.png
%{_datadir}/icons/hicolor/scalable/apps/fennecpace.svg

%changelog
* %{pkg_date} Dardrai <26252703+Dardrai@users.noreply.github.com> - %{pkg_version}-1
- Package of the FennecPace release binaries.
