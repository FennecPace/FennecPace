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
URL:            https://github.com/FennecPace/FennecPace
ExclusiveArch:  x86_64

Source0:        fennecpace
Source1:        fennecpace-scan
Source2:        fennecpace-dev
Source3:        fennecpace.desktop
# The workout file type (*.fpworkouts); shared-mime-info's file trigger updates the database.
Source4:        fennecpace.xml
Source5:        LICENSE
Source6:        icons.tar
# The built-in voice (packaging/voice/fetch.sh linux): data and the runtime library the app
# loads from there (not linked).
Source7:        voice.tar
# The third-party software in the programs and its licence texts (packaging/licences).
Source8:        THIRD-PARTY-LICENSES.txt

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
# The voice's runtime library is loaded with dlopen, so its libstdc++ is not seen either.
Requires:       libstdc++%{?_isa}
# Voice cues use the built-in voice; spd-say (speech-dispatcher-utils), else espeak-ng, only
# when it cannot speak.
Suggests:       (speech-dispatcher-utils or espeak-ng)
# Scanning codes with cameras that only PipeWire has (newer notebooks).
Suggests:       pipewire-gstreamer
Suggests:       gstreamer1-plugins-base
Suggests:       pipewire-utils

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
tar -xf %{SOURCE7}

%install
install -Dpm 0755 %{SOURCE0} %{buildroot}%{_bindir}/fennecpace
install -Dpm 0755 %{SOURCE1} %{buildroot}%{_bindir}/fennecpace-scan
install -Dpm 0755 %{SOURCE2} %{buildroot}%{_bindir}/fennecpace-dev
# The release profile keeps symbol names; strip them as for any packaged binary.
strip --strip-unneeded %{buildroot}%{_bindir}/fennecpace %{buildroot}%{_bindir}/fennecpace-scan \
  %{buildroot}%{_bindir}/fennecpace-dev
install -Dpm 0644 %{SOURCE3} %{buildroot}%{_datadir}/applications/fennecpace.desktop
install -Dpm 0644 %{SOURCE4} %{buildroot}%{_datadir}/mime/packages/fennecpace.xml
for dir in hicolor/*x*; do
  install -Dpm 0644 "$dir/fennecpace.png" \
    "%{buildroot}%{_datadir}/icons/hicolor/${dir#hicolor/}/apps/fennecpace.png"
done
install -pm 0644 %{SOURCE5} LICENSE
install -pm 0644 %{SOURCE8} THIRD-PARTY-LICENSES.txt
install -dm 0755 %{buildroot}%{_prefix}/lib/fennecpace/voice
install -pm 0644 voice/* %{buildroot}%{_prefix}/lib/fennecpace/voice/
cp -p voice/NOTICE.txt VOICE-NOTICE.txt

%check
desktop-file-validate %{buildroot}%{_datadir}/applications/fennecpace.desktop

%files
%license LICENSE VOICE-NOTICE.txt THIRD-PARTY-LICENSES.txt
%{_bindir}/fennecpace
%{_bindir}/fennecpace-scan
%{_bindir}/fennecpace-dev
%{_datadir}/applications/fennecpace.desktop
%{_datadir}/mime/packages/fennecpace.xml
%{_datadir}/icons/hicolor/*/apps/fennecpace.png
%{_prefix}/lib/fennecpace

%changelog
* %{pkg_date} Dardrai <26252703+Dardrai@users.noreply.github.com> - %{pkg_version}-1
- Package of the FennecPace release binaries.
