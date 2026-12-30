# The AppImageHub baseline with software graphics and no system WebKitGTK.
FROM ubuntu:22.04 AS desktop
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    git icewm xdotool imagemagick xvfb xauth shared-mime-info fontconfig hicolor-icon-theme fonts-dejavu-core mesa-vulkan-drivers libvulkan1 libgl1-mesa-dri libegl1-mesa libgles2 libgl1 \
    libxkbcommon-x11-0 dbus-x11 libasound2 ca-certificates && rm -rf /var/lib/apt/lists/*
RUN useradd --create-home tester
USER tester
WORKDIR /work
