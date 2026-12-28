# There are no debug packages, so the build needs no debug information either. The programs keep the names of their
# functions, with which a report of a crash is readable.
%global debug_package %{nil}
%global rustflags_debuginfo 0

Name:           jamb
Version:        2026.12.1
# A build before the release has `snapshot`, which sorts before the release and after older builds.
Release:        %{?snapshot:0.%{snapshot}}%{!?snapshot:1}%{?dist}
Summary:        Wayland desktop with floating windows and one thin bar

SourceLicense:  Apache-2.0 AND MIT
# The licenses of the crates in all programs. `packaging/build.sh` compares this line with the build.
License:        Apache-2.0 AND BSD-2-Clause AND BSD-3-Clause AND BSL-1.0 AND ISC AND MIT AND Unicode-3.0 AND Zlib AND (0BSD OR Apache-2.0 OR MIT) AND (Apache-2.0 OR Apache-2.0 WITH LLVM-exception OR MIT) AND (Apache-2.0 OR BSD-2-Clause OR MIT) AND (Apache-2.0 OR BSD-3-Clause) AND (Apache-2.0 OR BSD-3-Clause OR MIT) AND (Apache-2.0 OR GPL-2.0-only) AND (Apache-2.0 OR LGPL-2.1-or-later OR MIT) AND (Apache-2.0 OR MIT) AND (Apache-2.0 OR MIT OR Unlicense) AND (Apache-2.0 OR MIT OR Zlib) AND (MIT OR Unlicense)
URL:            https://github.com/collide2954/jamb
Source0:        jamb-%{version}.tar.gz
# The crates of Cargo.lock, so that the build needs no network.
Source1:        jamb-%{version}-vendor.tar.zst

ExclusiveArch:  x86_64

BuildRequires:  cargo-rpm-macros >= 26
# The bindings of PipeWire come from its headers.
BuildRequires:  clang-devel
BuildRequires:  gcc
BuildRequires:  pam-devel
BuildRequires:  systemd-rpm-macros
BuildRequires:  pkgconfig(egl)
BuildRequires:  pkgconfig(gbm)
BuildRequires:  pkgconfig(libinput)
BuildRequires:  pkgconfig(libpipewire-0.3)
BuildRequires:  pkgconfig(libseat)
BuildRequires:  pkgconfig(libudev)
BuildRequires:  pkgconfig(wayland-server)
BuildRequires:  pkgconfig(xkbcommon)

Requires:       jamb-bar = %{version}-%{release}
Requires:       jamb-compositor = %{version}-%{release}
Requires:       jamb-controls = %{version}-%{release}
Requires:       jamb-launcher = %{version}-%{release}
Requires:       jamb-lock = %{version}-%{release}
Requires:       jamb-notifications = %{version}-%{release}
Requires:       jamb-portal = %{version}-%{release}
Requires:       jamb-prompt = %{version}-%{release}
Requires:       dbus-tools
Recommends:     ptyxis
Recommends:     xdg-desktop-portal-gtk

%description
Jamb is a Wayland desktop. Windows float, and keys place them in halves, thirds
and quarters. This package installs all components and the session for the login
screen.

%package compositor
Summary:        Wayland compositor of Jamb
Requires:       adwaita-cursor-theme
Requires:       mesa-dri-drivers
# The keys for the volume use its program wpctl.
Requires:       wireplumber
# The program gsettings changes the apps between light and dark, and dconf stores the change.
Requires:       dconf
Requires:       glib2
Requires:       gsettings-desktop-schemas
# It shows the windows of X11 apps.
Requires:       xwayland-satellite

%description compositor
The compositor of Jamb draws the windows, and reads the keyboard and the
pointer. It also changes the volume and the brightness of the screen.

%package controls
Summary:        Panels of Jamb
Requires:       adwaita-sans-fonts
# Its program wpctl changes the volumes and the devices.
Requires:       wireplumber
# xdg-open shows the login page of a network.
Requires:       xdg-utils
Recommends:     bluez
Recommends:     NetworkManager-wifi
Recommends:     upower

%description controls
The panels open below the icons in the bar. They connect to networks and
to Bluetooth devices, change the sound and its devices, the brightness and the
power mode, and they suspend the computer or turn it off.

%package bar
Summary:        Bar of Jamb
Requires:       adwaita-sans-fonts

%description bar
The bar at the top of each screen shows the workspaces, the names of the
windows, the network, Bluetooth, the volume, the battery and the clock.

%package launcher
Summary:        Launcher of Jamb
Requires:       adwaita-sans-fonts

%description launcher
The launcher finds windows, apps and actions of the desktop by their names, and
shows the keys of each action.

%package lock
Summary:        Lock screen of Jamb
Requires:       adwaita-sans-fonts
Requires:       pam

%description lock
The lock screen hides the session until the user types the right password. It
also shows the time, the battery, the network, the music and the number of new
notifications.

%package notifications
Summary:        Notifications of Jamb
Requires:       adwaita-sans-fonts

%description notifications
The notifications of the apps appear as cards, and then in a list below the
clock. The list also shows the month. Another card shows the volume or the
brightness after a key.

%package portal
Summary:        Screen sharing of Jamb
Requires:       adwaita-sans-fonts
Requires:       pipewire
Requires:       xdg-desktop-portal

%description portal
An app that wants to share a screen or a window gets it only after a question to
the user. The pictures go to the app through PipeWire.

%package prompt
Summary:        Password dialog of Jamb
Requires:       adwaita-sans-fonts
Requires:       polkit
# A click on the notification of a drive opens it with this.
Requires:       xdg-utils
# Files finds the programs that still use a drive with this.
Recommends:     lsof
Recommends:     udisks2

%description prompt
The dialog asks for a password when a program needs the rights of an
administrator, or a password of the keyring, of an SSH key, of GnuPG, of a VPN,
of a network with an account or of an encrypted drive. It also mounts the drives
that the user plugs in.

%prep
%autosetup -a1
%cargo_prep -v vendor

%build
%cargo_build
%{cargo_license_summary}
%{cargo_license} > LICENSE.dependencies
%{cargo_vendor_manifest}
cp -p third-party/iced/LICENSE LICENSE.iced
cp -p third-party/lucide/LICENSE LICENSE.lucide

%install
install -Dpm 0755 target/rpm/jamb-compositor %{buildroot}%{_bindir}/jamb-compositor
install -Dpm 0755 target/rpm/jamb-bar %{buildroot}%{_libexecdir}/jamb-bar
install -Dpm 0755 target/rpm/jamb-controls %{buildroot}%{_libexecdir}/jamb-controls
install -Dpm 0755 target/rpm/jamb-launcher %{buildroot}%{_libexecdir}/jamb-launcher
install -Dpm 0755 target/rpm/jamb-lock %{buildroot}%{_libexecdir}/jamb-lock
install -Dpm 0644 data/jamb-lock.pam %{buildroot}%{_prefix}/lib/pam.d/jamb-lock
install -Dpm 0755 target/rpm/jamb-notifications %{buildroot}%{_libexecdir}/jamb-notifications
install -Dpm 0755 target/rpm/jamb-portal %{buildroot}%{_libexecdir}/jamb-portal
install -Dpm 0755 target/rpm/jamb-prompt %{buildroot}%{_libexecdir}/jamb-prompt
install -Dpm 0755 data/jamb-session %{buildroot}%{_bindir}/jamb-session
install -Dpm 0644 data/jamb.desktop -t %{buildroot}%{_datadir}/wayland-sessions
install -Dpm 0644 data/jamb.target data/jamb-bar.service data/jamb-notifications.service data/jamb-portal.service data/jamb-prompt.service -t %{buildroot}%{_userunitdir}
install -Dpm 0644 data/jamb-portals.conf -t %{buildroot}%{_datadir}/xdg-desktop-portal
install -Dpm 0644 data/jamb.portal -t %{buildroot}%{_datadir}/xdg-desktop-portal/portals
install -Dpm 0644 data/org.freedesktop.impl.portal.desktop.jamb.service -t %{buildroot}%{_datadir}/dbus-1/services

%check
# The tests of the code run in CI before this build.
# `desktop-file-validate` rejects the key DesktopNames, which the login screen needs.
grep -qx 'Exec=%{_bindir}/jamb-session' %{buildroot}%{_datadir}/wayland-sessions/jamb.desktop
nm --demangle %{buildroot}%{_bindir}/jamb-compositor | grep -q ' jamb_compositor::main$'
nm --demangle %{buildroot}%{_libexecdir}/jamb-bar | grep -q ' jamb_bar::main$'
nm --demangle %{buildroot}%{_libexecdir}/jamb-controls | grep -q ' jamb_controls::main$'
nm --demangle %{buildroot}%{_libexecdir}/jamb-launcher | grep -q ' jamb_launcher::main$'
nm --demangle %{buildroot}%{_libexecdir}/jamb-lock | grep -q ' jamb_lock::main$'
nm --demangle %{buildroot}%{_libexecdir}/jamb-notifications | grep -q ' jamb_notifications::main$'
nm --demangle %{buildroot}%{_libexecdir}/jamb-portal | grep -q ' jamb_portal::main$'
nm --demangle %{buildroot}%{_libexecdir}/jamb-prompt | grep -q ' jamb_prompt::main$'

%files
%license LICENSE
%{_bindir}/jamb-session
%{_datadir}/wayland-sessions/jamb.desktop
%{_datadir}/xdg-desktop-portal/jamb-portals.conf
%{_userunitdir}/jamb.target

%files compositor
%license LICENSE
%license LICENSE.dependencies
%license cargo-vendor.txt
%{_bindir}/jamb-compositor

%files controls
%license LICENSE
%license LICENSE.dependencies
%license cargo-vendor.txt
%license LICENSE.iced
%license LICENSE.lucide
%{_libexecdir}/jamb-controls

%files bar
%license LICENSE
%license LICENSE.dependencies
%license cargo-vendor.txt
%license LICENSE.iced
%license LICENSE.lucide
%{_libexecdir}/jamb-bar
%{_userunitdir}/jamb-bar.service

%files launcher
%license LICENSE
%license LICENSE.dependencies
%license cargo-vendor.txt
%license LICENSE.iced
%{_libexecdir}/jamb-launcher

%files lock
%license LICENSE
%license LICENSE.dependencies
%license cargo-vendor.txt
%license LICENSE.iced
%license LICENSE.lucide
%{_libexecdir}/jamb-lock
%{_prefix}/lib/pam.d/jamb-lock

%files notifications
%license LICENSE
%license LICENSE.dependencies
%license cargo-vendor.txt
%license LICENSE.iced
%license LICENSE.lucide
%{_libexecdir}/jamb-notifications
%{_userunitdir}/jamb-notifications.service

%files portal
%license LICENSE
%license LICENSE.dependencies
%license cargo-vendor.txt
%license LICENSE.iced
%license LICENSE.lucide
%{_libexecdir}/jamb-portal
%{_userunitdir}/jamb-portal.service
%{_datadir}/dbus-1/services/org.freedesktop.impl.portal.desktop.jamb.service
%{_datadir}/xdg-desktop-portal/portals/jamb.portal

%files prompt
%license LICENSE
%license LICENSE.dependencies
%license cargo-vendor.txt
%license LICENSE.iced
%license LICENSE.lucide
%{_libexecdir}/jamb-prompt
%{_userunitdir}/jamb-prompt.service

%changelog
* Sun Dec 27 2026 collide2954 <collide2954@users.noreply.github.com> - 2026.12.1-1
- Start the package
