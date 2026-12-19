#!/bin/sh
# linuxdeploy's library options for Sidelight's AppImage (the Makefile's `linux APPIMAGE=1`). linuxdeploy brings in
# what the program links; the libraries it opens only while running (the window's keyboard, X11 and Wayland parts,
# graphics) it can't see. Those are found by name in the program and bundled, except the system's own below: the C
# library; GLib, which loads the system's GIO modules, so must be the system's; and X11, xcb, Wayland's client, EGL, GL
# and Vulkan, which the system's graphics drivers share with the program (AppImage's own exclude list). A name in
# neither list that isn't on this machine stops the build, so nothing the program opens is ever left out unseen.
# A library in <folder> (built for the AppImage: the Makefile's libxkbcommon) is taken before the machine's own.
# Usage: appimage-libraries.sh <architecture> <program> [folder]
set -eu
arch=${1:?architecture}
program=${2:?program}
folder=${3:-}
system="libc.so.6 libm.so.6 libgcc_s.so.1 libglib-2.0.so.0 libgobject-2.0.so.0 libgio-2.0.so.0 libgmodule-2.0.so.0
	libgthread-2.0.so.0 libX11.so.6 libX11-xcb.so.1 libxcb.so.1 libwayland-client.so.0 libEGL.so.1 libGL.so.1
	libvulkan.so.1"
case $arch in
	x86_64) abi=x86-64 ;;
	aarch64 | arm64) abi=AArch64 ;;
	*) echo "appimage-libraries.sh: unknown architecture $arch" >&2; exit 1 ;;
esac
for lib in $system; do
	printf -- '--exclude-library=%s ' "$lib"
done
# Names as the program holds them, versioned (libxkbcommon-x11.so.0); an unversioned name is only a fallback of one.
for lib in $(strings -a "$program" | grep -oE 'lib[A-Za-z0-9_+-]+(\.[0-9]+)*\.so\.[0-9]+' | sort -u); do
	case " $(echo $system) " in *" $lib "*) continue ;; esac
	path=
	[ -n "$folder" ] && [ -e "$folder/$lib" ] && path=$folder/$lib
	[ -n "$path" ] || path=$(ldconfig -p | awk -v lib="$lib" -v abi="$abi" '$1 == lib && index($0, abi) { print $NF; exit }')
	if [ -z "$path" ]; then
		echo "appimage-libraries.sh: $program opens $lib, which isn't on this machine: install it, or list it" \
			"with the system's own" >&2
		exit 1
	fi
	printf -- '--library=%s ' "$path"
done
