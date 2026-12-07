Name:           konnext
Version:        0.1.0
Release:        1%{?dist}
Summary:        Cross-platform Rust KVM, clipboard, file, and screen sharing desk suite
License:        GPL-3.0-or-later
URL:            https://github.com/aka-0x4C3DD/konnext
Source0:        %{name}-%{version}.tar.gz
Source1:        vendor.tar.zst

BuildRequires:  cargo
BuildRequires:  rust >= 1.100
BuildRequires:  desktop-file-utils
BuildRequires:  appstream
BuildRequires:  zstd
BuildRequires:  pkgconfig(dbus-1)
BuildRequires:  pkgconfig(wayland-client)
BuildRequires:  pkgconfig(xkbcommon)
BuildRequires:  pkgconfig(x11)
BuildRequires:  pkgconfig(xtst)
BuildRequires:  pkgconfig(xi)
BuildRequires:  pkgconfig(alsa)
BuildRequires:  pkgconfig(libudev)
BuildRequires:  pkgconfig(libpipewire-0.3)
BuildRequires:  pkgconfig(fontconfig)
BuildRequires:  clang-devel
BuildRequires:  gcc-c++

%description
Konnext connects your computers and mobile devices into one encrypted desk
without cloud accounts, featuring native KDE, GNOME, Windows, macOS,
Android, and iOS interfaces.

%prep
%autosetup -n %{name}-%{version} -a 1
if [ ! -f .cargo/config.toml ] && [ -d vendor ]; then
  mkdir -p .cargo
  cat > .cargo/config.toml <<'EOF'
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "vendor"
EOF
fi

%build
cargo build --release --offline --locked -p konnext-desktop -p konnextd

%install
install -Dm755 target/release/konnext %{buildroot}%{_bindir}/konnext
install -Dm755 target/release/konnextd %{buildroot}%{_bindir}/konnextd
install -Dm644 packaging/linux/org.konnext.Konnext.desktop %{buildroot}%{_datadir}/applications/org.konnext.Konnext.desktop
install -Dm644 packaging/linux/org.konnext.Konnext.metainfo.xml %{buildroot}%{_datadir}/metainfo/org.konnext.Konnext.metainfo.xml
install -Dm644 packaging/icons/org.konnext.Konnext.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/org.konnext.Konnext.svg
install -Dm644 packaging/icons/org.konnext.Konnext-256.png %{buildroot}%{_datadir}/icons/hicolor/256x256/apps/org.konnext.Konnext.png
install -Dm644 packaging/icons/org.konnext.Konnext-512.png %{buildroot}%{_datadir}/icons/hicolor/512x512/apps/org.konnext.Konnext.png

%check
desktop-file-validate %{buildroot}%{_datadir}/applications/org.konnext.Konnext.desktop
appstreamcli validate --no-net %{buildroot}%{_datadir}/metainfo/org.konnext.Konnext.metainfo.xml

%files
%license LICENSE
%{_bindir}/konnext
%{_bindir}/konnextd
%{_datadir}/applications/org.konnext.Konnext.desktop
%{_datadir}/metainfo/org.konnext.Konnext.metainfo.xml
%{_datadir}/icons/hicolor/scalable/apps/org.konnext.Konnext.svg
%{_datadir}/icons/hicolor/256x256/apps/org.konnext.Konnext.png
%{_datadir}/icons/hicolor/512x512/apps/org.konnext.Konnext.png

%changelog
* Thu Dec 03 2026 Konnext Contributors <maintainers@konnext.org> - 0.1.0-1
- Initial Phase 0 package scaffold
