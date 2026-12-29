# scripts/dist çıktısını paketler; burada derleme yapılmaz. scripts/rpm çağırır.
%global debug_package %{nil}
%global __os_install_post %{nil}
%global _build_id_links none
# Paketteki PDFium yalnızca nvgui içindir; başka pakete sağlanmaz.
%global __provides_exclude_from ^%{_libdir}/nvgui/.*$

Name:           nvgui
Version:        %{nvgui_version}
Release:        %{nvgui_release}%{?dist}
Summary:        Wayland uygulamalarını bölmelere gömen Neovim arayüzü
# lib/libpdfium.so ayrı lisanslıdır: nvgui/share/licenses/pdfium
License:        GPL-3.0-or-later AND BSD-3-Clause AND Apache-2.0
URL:            https://github.com/efex50/nvgui
ExclusiveArch:  x86_64

Requires:       neovim >= 0.13
# Bu kütüphaneler çalışırken yüklenir; rpm bunları kendisi göremez.
Requires:       libvulkan.so.1()(64bit)
Requires:       libwayland-client.so.0()(64bit)
Requires:       libxkbcommon.so.0()(64bit)
Requires:       xkeyboard-config
# Dosya adıyla istenir: ffmpeg-free de RPM Fusion'ın ffmpeg'i de olur.
Recommends:     /usr/bin/ffmpeg
Recommends:     /usr/bin/ffprobe
Recommends:     mpv
Requires:       openssh-clients
Requires:       tar
Requires:       hicolor-icon-theme
Recommends:     mesa-vulkan-drivers
# Az kullanılanlar kendiliğinden kurulmaz; eksikse özellik kurulacak paketi söyleyen hata verir.
# Tek uzak uygulama ve sürümü farklı sunucu:
Suggests:       waypipe
# Uzak ses:
Suggests:       pulseaudio-utils
# Canvas SDK (>= 3.10), Jupyter hücreleri ve .ipynb (share/nvgui/python); sanal ortam da kullanılabilir.
Suggests:       python3
Suggests:       python3-ipykernel
Suggests:       python3-jupyter-client
# `:Nvgui html --live`:
Suggests:       webkitgtk6.0
Suggests:       python3-gobject

%description
Neovim için GPU ile çizen grafik arayüz. Wayland uygulamalarını, resim, PDF, Typst,
video ve müziği Neovim bölmelerinde gösterir; ssh üzerinden uzak oturum açar.
Python Canvas SDK'sı %{_libdir}/nvgui/share/nvgui/python altındadır.

%install
test -x %{nvgui_dist}/bin/nvgui-video
install -d %{buildroot}%{_libdir}/nvgui %{buildroot}%{_bindir}
cp -r %{nvgui_dist}/bin %{nvgui_dist}/lib %{nvgui_dist}/share %{buildroot}%{_libdir}/nvgui/
for bin in nvgui-mpris nvgui-color nvgui-diff; do test -x %{buildroot}%{_libdir}/nvgui/bin/$bin; done
ln -s ../%{_lib}/nvgui/bin/nvgui %{buildroot}%{_bindir}/nvgui
install -Dm644 %{nvgui_src}/rpm/nvgui.desktop %{buildroot}%{_datadir}/applications/nvgui.desktop
install -Dm644 %{nvgui_src}/rpm/nvgui.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/nvgui.svg
install -Dm644 %{nvgui_dist}/LICENSE %{buildroot}%{_licensedir}/nvgui/LICENSE
install -Dm644 %{nvgui_src}/README.md %{buildroot}%{_docdir}/nvgui/README.md
find %{buildroot} -type d -exec chmod 755 {} +
find %{buildroot} -type f -exec chmod 644 {} +
chmod 755 %{buildroot}%{_libdir}/nvgui/bin/* %{buildroot}%{_libdir}/nvgui/lib/*.so

%files
%license %{_licensedir}/nvgui/LICENSE
%doc %{_docdir}/nvgui/README.md
%{_bindir}/nvgui
%{_libdir}/nvgui
%{_datadir}/applications/nvgui.desktop
%{_datadir}/icons/hicolor/scalable/apps/nvgui.svg
