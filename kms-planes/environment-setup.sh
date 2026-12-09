#!/bin/bash
# Slint multi-plane KMS testing: UML kernel with VKMS (+ crtc-N/frame debugfs, overlay alpha and pixel blend mode patch) and uinput, run-in-kms, kms-frame.
set -e
[ -d slint ] || exit 0
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq && apt-get install -y -qq flex bison bc libelf-dev libssl-dev libdrm-tests imagemagick mesa-vulkan-drivers libgbm-dev libgl1-mesa-dri strace \
  udev libinput10 libinput-tools libinput-dev libudev-dev libxkbcommon-dev >/dev/null
if [ ! -x /opt/kms-uml/linux ]; then
  mkdir -p /opt/kms-uml/src && cd /opt/kms-uml/src
  curl -sSL https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-6.18.tar.xz | tar xJ --strip-components=1
  patch -p1 -s <<'PATCH'
--- a/drivers/gpu/drm/vkms/vkms_composer.c
+++ b/drivers/gpu/drm/vkms/vkms_composer.c
@@ -37,17 +37,41 @@
  * drm_plane_create_blend_mode_property(). Also, this formula assumes a
  * completely opaque background.
  */
+static u16 scale_channel(u16 value, u16 plane_alpha)
+{
+	return DIV_ROUND_CLOSEST((u32)value * plane_alpha, 0xffff);
+}
+
 static void pre_mul_alpha_blend(const struct line_buffer *stage_buffer,
-				struct line_buffer *output_buffer, int x_start, int pixel_count)
+				struct line_buffer *output_buffer, int x_start, int pixel_count,
+				u16 plane_alpha, u16 blend_mode)
 {
 	struct pixel_argb_u16 *out = &output_buffer->pixels[x_start];
 	const struct pixel_argb_u16 *in = &stage_buffer->pixels[x_start];
 
 	for (int i = 0; i < pixel_count; i++) {
+		struct pixel_argb_u16 px = in[i];
+
+		/* Coverage takes the color as not pre-multiplied, None ignores the pixel's alpha. */
+		if (blend_mode == DRM_MODE_BLEND_COVERAGE) {
+			px.r = scale_channel(px.r, px.a);
+			px.g = scale_channel(px.g, px.a);
+			px.b = scale_channel(px.b, px.a);
+		} else if (blend_mode == DRM_MODE_BLEND_PIXEL_NONE) {
+			px.a = 0xffff;
+		}
+
+		/* The plane's alpha property scales the pre-multiplied pixel as a whole. */
+		if (plane_alpha != 0xffff) {
+			px.a = scale_channel(px.a, plane_alpha);
+			px.r = scale_channel(px.r, plane_alpha);
+			px.g = scale_channel(px.g, plane_alpha);
+			px.b = scale_channel(px.b, plane_alpha);
+		}
 		out[i].a = (u16)0xffff;
-		out[i].r = pre_mul_blend_channel(in[i].r, out[i].r, in[i].a);
-		out[i].g = pre_mul_blend_channel(in[i].g, out[i].g, in[i].a);
-		out[i].b = pre_mul_blend_channel(in[i].b, out[i].b, in[i].a);
+		out[i].r = pre_mul_blend_channel(px.r, out[i].r, px.a);
+		out[i].g = pre_mul_blend_channel(px.g, out[i].g, px.a);
+		out[i].b = pre_mul_blend_channel(px.b, out[i].b, px.a);
 	}
 }
 
@@ -349,7 +373,8 @@
 				       pixel_count, &stage_buffer->pixels[dst_x_start]);
 
 	pre_mul_alpha_blend(stage_buffer, output_buffer,
-			    dst_x_start, pixel_count);
+			    dst_x_start, pixel_count, current_plane->frame_info->alpha,
+			    current_plane->frame_info->pixel_blend_mode);
 }
 
 /**
@@ -368,7 +393,7 @@
 static void blend(struct vkms_writeback_job *wb,
 		  struct vkms_crtc_state *crtc_state,
 		  u32 *crc32, struct line_buffer *stage_buffer,
-		  struct line_buffer *output_buffer, size_t row_size)
+		  struct line_buffer *output_buffer, size_t row_size, u8 *frame)
 {
 	struct vkms_plane_state **plane = crtc_state->active_planes;
 	u32 n_active_planes = crtc_state->num_active_planes;
@@ -397,6 +422,12 @@
 
 		*crc32 = crc32_le(*crc32, (void *)output_buffer->pixels, row_size);
 
+		for (int x = 0; frame && x < crtc_x_limit; x++, frame += 3) {
+			frame[0] = output_buffer->pixels[x].r >> 8;
+			frame[1] = output_buffer->pixels[x].g >> 8;
+			frame[2] = output_buffer->pixels[x].b >> 8;
+		}
+
 		if (wb)
 			vkms_writeback_row(wb, output_buffer, y);
 	}
@@ -430,11 +461,16 @@
 	return 0;
 }
 
+/* "P6\n%4d %4d\n255\n" */
+#define PPM_HEADER 17
+
 static int compose_active_planes(struct vkms_writeback_job *active_wb,
 				 struct vkms_crtc_state *crtc_state,
 				 u32 *crc32)
 {
-	size_t line_width, pixel_size = sizeof(struct pixel_argb_u16);
+	struct debugfs_blob_wrapper *frame = &drm_crtc_to_vkms_output(crtc_state->base.crtc)->frame;
+	int height = crtc_state->base.mode.vdisplay;
+	size_t size, line_width, pixel_size = sizeof(struct pixel_argb_u16);
 	struct line_buffer output_buffer, stage_buffer;
 	int ret = 0;
 
@@ -455,6 +491,7 @@
 	line_width = crtc_state->base.mode.hdisplay;
 	stage_buffer.n_pixels = line_width;
 	output_buffer.n_pixels = line_width;
+	size = PPM_HEADER + line_width * height * 3;
 
 	stage_buffer.pixels = kvmalloc(line_width * pixel_size, GFP_KERNEL);
 	if (!stage_buffer.pixels) {
@@ -469,8 +506,16 @@
 		goto free_stage_buffer;
 	}
 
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
 
 	kvfree(output_buffer.pixels);
 free_stage_buffer:
--- a/drivers/gpu/drm/vkms/vkms_crtc.c
+++ b/drivers/gpu/drm/vkms/vkms_crtc.c
@@ -153,7 +153,14 @@
 		INIT_WORK(&vkms_state->composer_work, vkms_composer_worker);
 }
 
+static int vkms_crtc_late_register(struct drm_crtc *crtc)
+{
+	debugfs_create_blob("frame", 0444, crtc->debugfs_entry, &drm_crtc_to_vkms_output(crtc)->frame);
+	return 0;
+}
+
 static const struct drm_crtc_funcs vkms_crtc_funcs = {
+	.late_register		= vkms_crtc_late_register,
 	.set_config             = drm_atomic_helper_set_config,
 	.page_flip              = drm_atomic_helper_page_flip,
 	.reset                  = vkms_atomic_crtc_reset,
--- a/drivers/gpu/drm/vkms/vkms_drv.h
+++ b/drivers/gpu/drm/vkms/vkms_drv.h
@@ -3,6 +3,7 @@
 #ifndef _VKMS_DRV_H_
 #define _VKMS_DRV_H_
 
+#include <linux/debugfs.h>
 #include <linux/hrtimer.h>
 
 #include <drm/drm.h>
@@ -43,6 +44,8 @@
 	struct drm_rect src, dst;
 	struct iosys_map map[DRM_FORMAT_MAX_PLANES];
 	unsigned int rotation;
+	u16 alpha;
+	u16 pixel_blend_mode;
 };
 
 /**
@@ -224,6 +227,9 @@
 	struct vkms_crtc_state *composer_state;
 
 	spinlock_t composer_lock;
+
+	/* Last composed frame as a PPM image, read through crtc-N/frame in debugfs. */
+	struct debugfs_blob_wrapper frame;
 };
 
 struct vkms_config;
--- a/drivers/gpu/drm/vkms/vkms_plane.c
+++ b/drivers/gpu/drm/vkms/vkms_plane.c
@@ -141,6 +141,8 @@
 	memcpy(&frame_info->src, &new_state->src, sizeof(struct drm_rect));
 	memcpy(&frame_info->dst, &new_state->dst, sizeof(struct drm_rect));
 	frame_info->fb = fb;
+	frame_info->alpha = new_state->alpha;
+	frame_info->pixel_blend_mode = new_state->pixel_blend_mode;
 	memcpy(&frame_info->map, &shadow_plane_state->data, sizeof(frame_info->map));
 	drm_framebuffer_get(frame_info->fb);
 	frame_info->rotation = new_state->rotation;
@@ -231,6 +233,14 @@
 
 	drm_plane_helper_add(&plane->base, &vkms_plane_helper_funcs);
 
+	if (type == DRM_PLANE_TYPE_OVERLAY) {
+		drm_plane_create_alpha_property(&plane->base);
+		drm_plane_create_blend_mode_property(&plane->base,
+						     BIT(DRM_MODE_BLEND_PIXEL_NONE) |
+						     BIT(DRM_MODE_BLEND_PREMULTI) |
+						     BIT(DRM_MODE_BLEND_COVERAGE));
+	}
+
 	drm_plane_create_rotation_property(&plane->base, DRM_MODE_ROTATE_0,
 					   DRM_MODE_ROTATE_MASK | DRM_MODE_REFLECT_MASK);
 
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
