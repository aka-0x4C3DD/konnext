Name:           konnext
Version:        0.1.0
Release:        1%{?dist}
Summary:        Cross-platform Rust KVM, clipboard, file, and screen sharing desk suite
License:        GPL-3.0-or-later
URL:            https://github.com/aka-0x4C3DD/konnext
Source0:        %{name}-%{version}.tar.gz

BuildRequires:  cargo
BuildRequires:  rust >= 1.100
BuildRequires:  desktop-file-utils

%description
Konnext connects your computers and mobile devices into one encrypted desk
without cloud accounts, featuring native KDE, GNOME, Windows, macOS,
Android, and iOS interfaces.

%prep
%autosetup -n %{name}-%{version}

%build
cargo build --release --locked -p konnext-desktop

%install
install -Dm755 target/release/konnext %{buildroot}%{_bindir}/konnext
install -Dm644 packaging/linux/org.konnext.Konnext.desktop %{buildroot}%{_datadir}/applications/org.konnext.Konnext.desktop
install -Dm644 packaging/linux/org.konnext.Konnext.metainfo.xml %{buildroot}%{_datadir}/metainfo/org.konnext.Konnext.metainfo.xml

%check
desktop-file-validate %{buildroot}%{_datadir}/applications/org.konnext.Konnext.desktop

%files
%license LICENSE
%{_bindir}/konnext
%{_datadir}/applications/org.konnext.Konnext.desktop
%{_datadir}/metainfo/org.konnext.Konnext.metainfo.xml

%changelog
* Thu Dec 03 2026 Konnext Contributors <maintainers@konnext.org> - 0.1.0-1
- Initial Phase 0 package scaffold
