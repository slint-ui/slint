#!/bin/bash
# Slint multi-plane KMS testing: UML kernel with VKMS (+ crtc-N/frame debugfs and overlay alpha patch) and uinput, run-in-kms, kms-frame.
set -e
[ -d slint ] || exit 0
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq && apt-get install -y -qq flex bison bc libelf-dev libssl-dev libdrm-tests imagemagick mesa-vulkan-drivers libgbm-dev libgl1-mesa-dri strace \
  udev libinput10 libinput-tools libinput-dev libudev-dev libxkbcommon-dev >/dev/null
if [ ! -x /opt/kms-uml/linux ]; then
  mkdir -p /opt/kms-uml/src && cd /opt/kms-uml/src
  curl -sSL https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-6.18.tar.xz | tar xJ --strip-components=1
  patch -p1 -s <<'PATCH'
--- a/drivers/gpu/drm/vkms/vkms_drv.h
+++ b/drivers/gpu/drm/vkms/vkms_drv.h
@@ -5,0 +6 @@
+#include <linux/debugfs.h>
@@ -45,0 +47 @@
+	u16 alpha;
@@ -226,0 +229,3 @@
+
+	/* Last composed frame as a PPM image, read through crtc-N/frame in debugfs. */
+	struct debugfs_blob_wrapper frame;
--- a/drivers/gpu/drm/vkms/vkms_composer.c
+++ b/drivers/gpu/drm/vkms/vkms_composer.c
@@ -39,0 +40,5 @@
+static u16 scale_channel(u16 value, u16 plane_alpha)
+{
+	return DIV_ROUND_CLOSEST((u32)value * plane_alpha, 0xffff);
+}
+
@@ -41 +46,2 @@
-				struct line_buffer *output_buffer, int x_start, int pixel_count)
+				struct line_buffer *output_buffer, int x_start, int pixel_count,
+				u16 plane_alpha)
@@ -46,0 +53,9 @@
+		struct pixel_argb_u16 px = in[i];
+
+		/* The plane's alpha property scales the pre-multiplied pixel as a whole. */
+		if (plane_alpha != 0xffff) {
+			px.a = scale_channel(px.a, plane_alpha);
+			px.r = scale_channel(px.r, plane_alpha);
+			px.g = scale_channel(px.g, plane_alpha);
+			px.b = scale_channel(px.b, plane_alpha);
+		}
@@ -48,3 +63,3 @@
-		out[i].r = pre_mul_blend_channel(in[i].r, out[i].r, in[i].a);
-		out[i].g = pre_mul_blend_channel(in[i].g, out[i].g, in[i].a);
-		out[i].b = pre_mul_blend_channel(in[i].b, out[i].b, in[i].a);
+		out[i].r = pre_mul_blend_channel(px.r, out[i].r, px.a);
+		out[i].g = pre_mul_blend_channel(px.g, out[i].g, px.a);
+		out[i].b = pre_mul_blend_channel(px.b, out[i].b, px.a);
@@ -352 +367 @@
-			    dst_x_start, pixel_count);
+			    dst_x_start, pixel_count, current_plane->frame_info->alpha);
@@ -371 +386 @@
-		  struct line_buffer *output_buffer, size_t row_size)
+		  struct line_buffer *output_buffer, size_t row_size, u8 *frame)
@@ -399,0 +415,6 @@
+		for (int x = 0; frame && x < crtc_x_limit; x++, frame += 3) {
+			frame[0] = output_buffer->pixels[x].r >> 8;
+			frame[1] = output_buffer->pixels[x].g >> 8;
+			frame[2] = output_buffer->pixels[x].b >> 8;
+		}
+
@@ -432,0 +454,3 @@
+/* "P6\n%4d %4d\n255\n" */
+#define PPM_HEADER 17
+
@@ -437 +461,3 @@
-	size_t line_width, pixel_size = sizeof(struct pixel_argb_u16);
+	struct debugfs_blob_wrapper *frame = &drm_crtc_to_vkms_output(crtc_state->base.crtc)->frame;
+	int height = crtc_state->base.mode.vdisplay;
+	size_t size, line_width, pixel_size = sizeof(struct pixel_argb_u16);
@@ -457,0 +484 @@
+	size = PPM_HEADER + line_width * height * 3;
@@ -472,2 +499,10 @@
-	blend(active_wb, crtc_state, crc32, &stage_buffer,
-	      &output_buffer, line_width * pixel_size);
+	if (frame->size != size) {
+		kvfree(frame->data);
+		frame->data = kvmalloc(size, GFP_KERNEL);
+		frame->size = frame->data ? size : 0;
+	}
+	if (frame->data)
+		snprintf(frame->data, PPM_HEADER + 1, "P6\n%4zu %4d\n255\n", line_width, height);
+
+	blend(active_wb, crtc_state, crc32, &stage_buffer, &output_buffer,
+	      line_width * pixel_size, frame->data ? frame->data + PPM_HEADER : NULL);
--- a/drivers/gpu/drm/vkms/vkms_crtc.c
+++ b/drivers/gpu/drm/vkms/vkms_crtc.c
@@ -155,0 +156,6 @@
+static int vkms_crtc_late_register(struct drm_crtc *crtc)
+{
+	debugfs_create_blob("frame", 0444, crtc->debugfs_entry, &drm_crtc_to_vkms_output(crtc)->frame);
+	return 0;
+}
+
@@ -156,0 +163 @@
+	.late_register		= vkms_crtc_late_register,
--- a/drivers/gpu/drm/vkms/vkms_plane.c
+++ b/drivers/gpu/drm/vkms/vkms_plane.c
@@ -143,0 +144 @@
+	frame_info->alpha = new_state->alpha;
@@ -232,0 +234,3 @@
+
+	if (type == DRM_PLANE_TYPE_OVERLAY)
+		drm_plane_create_alpha_property(&plane->base);
PATCH
  make ARCH=um defconfig >/dev/null
  ./scripts/config -e VIRTIO_UML -e UML_PCI_OVER_VIRTIO -e DRM -e DRM_VKMS -e DEVTMPFS -e DEVTMPFS_MOUNT -e HOSTFS -e DEBUG_FS \
    -e INPUT_EVDEV -e INPUT_MISC -e INPUT_UINPUT
  make ARCH=um olddefconfig >/dev/null && make ARCH=um -j"$(nproc)" linux >/dev/null
  cp linux /opt/kms-uml/linux && cd / && rm -rf /opt/kms-uml/src
fi
cat > /usr/local/bin/run-in-kms <<'SCRIPT'
#!/bin/sh
# run-in-kms CMD...: runs CMD as root in a UML guest with VKMS (8 overlay planes) and debugfs.
# The guest sees this machine's filesystem, working directory and environment.
# KMS_KERNEL_ARGS adds kernel arguments, such as vkms.enable_cursor=0.
I=$(mktemp /tmp/kms-init.XXXXXX)
{ echo '#!/bin/sh'
  echo 'mount -t proc p /proc; mount -t sysfs s /sys; mount -t debugfs d /sys/kernel/debug'
  export -p; echo "cd '$PWD'"
  for a; do printf "'%s' " "$(printf %s "$a" | sed "s/'/'\\\\''/g")"; done
  echo; echo "echo \$? > '$I.rc'; halt -f"; } > "$I"
chmod +x "$I"
/opt/kms-uml/linux mem=2G root=/dev/root rootfstype=hostfs rootflags=/ rw vkms.enable_overlay=1 $KMS_KERNEL_ARGS \
  init="$I" con=null con0=fd:0,fd:1 quiet 2>&1 | grep -vE '^\[|^Warning: tempdir|ubd device|^Halting|^reboot:'
RC=$(cat "$I.rc" 2>/dev/null || echo 1); rm -f "$I" "$I.rc"; exit "$RC"
SCRIPT
cat > /usr/local/bin/kms-frame <<'SCRIPT'
#!/bin/sh
# kms-frame OUT.ppm [crtc-N]: saves the frame the VKMS display controller composed.
C=/sys/kernel/debug/dri/0/${2:-crtc-0}
echo auto > "$C/crc/control" && exec 3< "$C/crc/data" || exit 1
dd bs=256 count=2 status=none <&3 >/dev/null  # wait for two composed frames
exec 3<&- && sleep 0.1 && cat "$C/frame" > "$1"  # the composer is stopped, so the frame is stable
SCRIPT
chmod +x /usr/local/bin/run-in-kms /usr/local/bin/kms-frame
