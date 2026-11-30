"""Native-pixel diagnostics for the photographic benchmark."""

import subprocess

import numpy as np
from PIL import Image, ImageDraw, ImageFont


def rgb16(path, size, crop=None):
    command = ["magick", str(path)]
    if crop:
        x, y, w, h = crop
        command += ["-crop", f"{w}x{h}+{x}+{y}", "+repage"]
    data = subprocess.check_output([*command, "-depth", "16", "-endian", "MSB", "rgb:-"])
    w, h = size
    return np.frombuffer(data, dtype=">u2").reshape(h, w, 3)


def save_rgb(path, pixels):
    Image.fromarray(np.uint8(np.clip(pixels, 0, 1) * 255)).save(path)


def linear(pixels):
    srgb = np.float32(pixels) / 65535
    return np.where(srgb <= .04045, srgb / 12.92, ((srgb + .055) / 1.055) ** 2.4)


def lab(rgb):
    # OKLab from linear sRGB. Only differences within the same output profile are used.
    lms = rgb @ np.float32([[.4122214708, .5363325363, .0514459929],
                            [.2119034982, .6806995451, .1073969566],
                            [.0883024619, .2817188376, .6299787005]]).T
    return np.cbrt(lms) @ np.float32([[.2104542553, .7936177850, -.0040720468],
                                     [1.9779984951, -2.4285922050, .4505937099],
                                     [.0259040371, .7827717662, -.8086757660]]).T


def luma(rgb):
    return rgb @ np.float32([.2126, .7152, .0722])


def laplacian(values):
    p = np.pad(values, 1, mode="edge")
    return 4 * values - p[1:-1, 2:] - p[1:-1, :-2] - p[:-2, 1:-1] - p[2:, 1:-1]


def mask_overlay(path, rgb, target, protect):
    display = rgb.astype(np.float32) / 65535
    for mask, color in [(target, [0.15, 0.85, 0.55]), (protect, [1, 0.2, 0.28])]:
        display[mask] = .65 * display[mask] + .35 * np.array(color)
    save_rgb(path, display)


def spatial_masks(roi, strokes):
    """Euclidean distance to the fixed source-grid path and the extent of its brush."""
    x, y, w, h = roi
    yy, xx = np.ogrid[y:y+h, x:x+w]
    distance = np.full((h, w), np.inf)
    support = np.zeros((h, w), bool)
    for stroke in strokes:
        points = [(p["x"], p["y"]) for p in stroke["path"]]
        for (ax, ay), (bx, by) in zip(points, points[1:] or points):
            dx, dy = bx - ax, by - ay
            px, py = xx + .5 - ax, yy + .5 - ay
            t = np.clip((px * dx + py * dy) / (dx*dx + dy*dy), 0, 1) if dx or dy else 0
            d = np.hypot(px - t * dx, py - t * dy)
            distance = np.minimum(distance, d)
            # A dab has a half-pixel antialiasing fringe beyond its nominal radius.
            support |= d < stroke["brush"]["radius"] + .5
    return distance, support


def mean(values, mask):
    selected = values[mask]
    return float(np.mean(selected, dtype=np.float64)) if selected.size else None


def boundary_jump(before, after, area, protect=None):
    """P95 change in the linear-luma step across in/out adjacency pairs."""
    delta = after - before
    area = area.astype(np.int8)
    protect = protect.astype(np.int8) if protect is not None else None
    changes = []
    for axis in (0, 1):
        valid = np.diff(area, axis=axis) != 0
        if protect is not None:
            valid &= np.diff(protect, axis=axis) == 0
        changes.append(np.abs(np.diff(delta, axis=axis)[valid]))
    values = np.concatenate(changes)
    return float(np.quantile(values, .95)) if values.size else None


def repair_metrics(a, b, roi, definition, donor, distance):
    result = {}
    if definition["settings"]["tool"] in ("heal", "clone"):
        x, y, w, h = roi
        valid = np.isfinite(distance) & (distance < min(3, definition["settings"]["strokes"][0]["stroke"]["brush"]["radius"]))
        context = (distance >= 5) & (distance < 11)
        original_mean, edited_mean = (mean(values, context) for values in (a, b))
        if original_mean is not None and edited_mean is not None:
            prior = mean(np.abs(a - original_mean), valid)
            after = mean(np.abs(b - edited_mean), valid)
            result["spot_contrast_gain"] = prior - after
            result["spot_contrast_before"] = prior
            result["spot_contrast_after"] = after
        center = definition.get("probes", {}).get("repair_center")
        if donor and center:
            ax, ay = int(center[0] - x), int(center[1] - y)
            dx, dy = int(donor["x"] - x), int(donor["y"] - y)
            if all(3 <= px < w-3 and 3 <= py < h-3 for px, py in [(ax, ay), (dx, dy)]):
                high = laplacian(b)
                patch = high[ay-3:ay+4, ax-3:ax+4].ravel()
                other = high[dy-3:dy+4, dx-3:dx+4].ravel()
                if patch.std() > 1e-7 and other.std() > 1e-7:
                    result["donor_texture_correlation"] = float(np.corrcoef(patch, other)[0, 1])
            result.setdefault("donor_texture_correlation", None)
    if "flyaway" in definition["intent"].lower() or "strand" in definition["expected"].lower():
        center = distance <= 1.3
        sides = (distance >= 4) & (distance <= 6)
        result["strand_contrast_before"] = mean(a, sides) - mean(a, center)
        result["strand_contrast_after"] = mean(b, sides) - mean(b, center)
        result["strand_absolute_contrast_gain"] = (
            abs(result["strand_contrast_before"]) - abs(result["strand_contrast_after"]))
        result["strand_contrast_gain"] = result["strand_contrast_before"] - result["strand_contrast_after"]
    return result


def profile_error(a, b, roi, anatomy):
    """Independent scanline check of a rendered horizontal contour shift."""
    ox, oy, w, h = roi
    errors = []
    for old, new in zip(anatomy["before"], anatomy["after"]):
        x, y = int(old["x"] - ox), int(old["y"] - oy)
        requested = new["x"] - old["x"]
        if not (33 <= x < w-33 and 4 <= y < h-4 and abs(requested) >= 2):
            continue
        left = np.diff(np.mean(a[y-3:y+4, x-10:x+11], axis=0))
        right = np.diff(np.mean(b[y-3:y+4, x-32:x+33], axis=0))
        if np.std(left) < .0005:
            continue
        scores = []
        for dx in range(-15, 16):
            test = right[22+dx:42+dx]
            score = np.corrcoef(left, test)[0, 1] if np.std(test) > 1e-7 else -1
            scores.append(score)
        peak = int(np.argmax(scores))
        if scores[peak] >= .7:
            errors.append(abs(peak - 15 - requested))
    return max(errors) if len(errors) == len(anatomy["before"]) else None


def pixel_metrics(directory, definition, before, after, target, protect, reference=None,
                  donor=None, anatomy=None):
    """Score the sRGB 16-bit render within the pinned ROI."""
    roi = definition["roi"]
    size = roi[2:]
    a, b = rgb16(before, size), rgb16(after, size)
    linear_a, linear_b = linear(a), linear(b)
    la, lb = luma(linear_a), luma(linear_b)
    a8, b8 = a.astype(np.float32) / 65535, b.astype(np.float32) / 65535
    save_rgb(directory / "native-pair.png", np.concatenate([a8, b8], axis=1))
    delta = np.max(np.abs(b8 - a8), axis=2)
    heat = np.stack([np.minimum(16 * delta, 1), np.minimum(5 * delta, 1),
                     np.minimum(2 * delta, 1)], axis=2)
    save_rgb(directory / "difference.png", heat)
    changed = np.any(a != b, axis=2)
    settings = definition.get("settings", {})
    strokes = [item.get("stroke", item) for item in settings.get("strokes", [])]
    if strokes:
        distance, brush = spatial_masks(roi, strokes)
        target = target & brush
    mask_overlay(directory / "regions.png", a, target, protect)
    active = target & ~protect
    if not active.any():
        raise ValueError("The native ROI has no eligible target pixels")
    chroma_a, chroma_b = lab(linear_a)[..., 1:], lab(linear_b)[..., 1:]
    old_hf, new_hf = np.abs(laplacian(la)), np.abs(laplacian(lb))
    old_texture, new_texture = mean(old_hf, active), mean(new_hf, active)
    texture = np.concatenate([old_hf, new_hf], axis=1)
    save_rgb(directory / "texture.png", np.repeat(texture[..., None] * 12, 3, axis=2))
    chroma_map = np.linalg.norm(chroma_b - chroma_a, axis=2)
    save_rgb(directory / "chroma.png", np.repeat(chroma_map[..., None] * 16, 3, axis=2))
    result = {
        "target_pixels": int(np.count_nonzero(active)),
        "target_changed_pixels": int(np.count_nonzero(changed & active)),
        "target_luminance_delta": mean(lb - la, active),
        "target_luminance_mae": mean(np.abs(lb - la), active),
        "target_oklab_chroma_delta": mean(chroma_map, active),
        "texture_retention": new_texture / old_texture if old_texture > 1e-9 else None,
        "new_high_clip_fraction": mean((b == 65535).any(axis=2) & ~(a == 65535).any(axis=2), active),
        "new_black_clip_fraction": mean((b == 0).all(axis=2) & ~(a == 0).all(axis=2), active),
    }
    if definition["kind"] in ("retouch", "reshape", "external"):
        result["outside_support_changed_pixels"] = int(np.count_nonzero(changed & ~target))
        result["outside_support_pixels"] = int(np.count_nonzero(~target))
        result["protected_changed_pixels"] = int(np.count_nonzero(changed & protect))
        result["protected_sample_pixels"] = int(np.count_nonzero(protect))
    if definition["kind"] == "reshape":
        result["background_rgb_mae"] = mean(delta, ~target)
        if anatomy:
            result["profile_request_error_pixels"] = profile_error(la, lb, roi, anatomy)
    if reference:
        source, dimensions, cover = reference
        swatch = lab(linear(rgb16(source, dimensions)))[cover][:, 1:].mean(axis=0)
        pre = np.linalg.norm(chroma_a[active].mean(axis=0) - swatch)
        post = np.linalg.norm(chroma_b[active].mean(axis=0) - swatch)
        result.update(chroma_distance_before=float(pre), chroma_distance_after=float(post),
                      chroma_distance_gain=float(pre-post))
    if settings.get("tool") in ("heal", "clone", "inpaint") or definition["kind"] == "external":
        result["boundary_jump_p95"] = boundary_jump(la, lb, target, protect)
    if strokes:
        result.update(repair_metrics(la, lb, roi, definition, donor, distance))
    return result


def contact(entries, output, columns):
    rows = (len(entries) + columns - 1) // columns
    width, height = 380, 215
    sheet = Image.new("RGB", (width * columns, height * rows), "#171b20")
    draw = ImageDraw.Draw(sheet)
    font = ImageFont.load_default(size=14)
    for i, (label, path) in enumerate(entries):
        x, y = (i % columns) * width, (i // columns) * height
        with Image.open(path) as source:
            image = source.convert("RGB")
        image.thumbnail((width - 16, height - 30))
        sheet.paste(image, (x + (width - image.width) // 2, y + 2))
        draw.text((x + 8, y + height - 25), label, fill="white", font=font)
    sheet.save(output, quality=90)
