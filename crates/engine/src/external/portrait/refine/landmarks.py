"""Measure face correspondence and its stability at multiple detection scales."""
import sys
import subprocess
import cv2
import mediapipe as mp
import numpy as np


def detect(mesh, image):
    samples = []
    for scale in (1., .78, 1.35):
        frame = cv2.resize(image, None, fx=scale, fy=scale)
        faces = mesh.process(cv2.cvtColor(frame, cv2.COLOR_BGR2RGB)).multi_face_landmarks
        if not faces:
            continue
        points = [np.array([(p.x, p.y) for p in face.landmark]) for face in faces]
        areas = [np.prod(np.ptp(p, axis=0)) for p in points]
        if len(areas) > 1 and sorted(areas)[-2] > .45 * max(areas):
            continue
        samples.append(points[np.argmax(areas)])
    if len(samples) < 2:
        raise ValueError("Missing or ambiguous principal face")
    return np.column_stack([np.median(samples, axis=0), np.std(samples, axis=0)]), len(samples)


def features(image, scale):
    gray = cv2.cvtColor(image, cv2.COLOR_BGR2GRAY).astype(np.float32)
    smoothed = cv2.GaussianBlur(gray, (0, 0), max(1, scale * .014))
    return smoothed - cv2.GaussianBlur(smoothed, (0, 0), scale * .06)


def correspondences(source, candidate, a, b):
    height, width = candidate.shape[:2]
    a, b = a[:, :2] * [width, height], b[:, :2] * [width, height]
    scale = np.linalg.norm(a[33] - a[263])
    side = 2 * int(scale * .12) + 1
    radius = max(3, int(scale * .055))
    reference = features(cv2.resize(source, (width, height)), scale)
    target = features(candidate, scale)
    y, x = np.mgrid[-radius:radius+1, -radius:radius+1]
    for p, q in zip(a, b):
        patch = cv2.getRectSubPix(reference, (side, side), tuple(p))
        size = side + 2 * radius
        search = cv2.getRectSubPix(target, (size, size), tuple(p))
        if patch.std() < 1:
            yield 0, 0, 0
            continue
        scores = cv2.matchTemplate(search, patch, cv2.TM_CCOEFF_NORMED)
        prior = np.clip(q-p, -radius, radius)
        cost = (x*x+y*y)*.02 + ((x-prior[0])**2 + (y-prior[1])**2)*.012
        row, col = np.unravel_index(np.argmax(scores - cost/radius**2), scores.shape)
        after = scores[row, col]
        gain = np.clip((after - scores[radius, radius] - .006)/.042, 0, 1)
        reliability = np.clip((after - .42)/.35, 0, 1)
        yield gain*reliability*x[row,col], gain*reliability*y[row,col], reliability


def magick(*args):
    subprocess.run(["magick", *args], check=True)


if __name__ == "__main__":
    sw, sh, width, height = map(int, sys.argv[1:])
    profile = "/System/Library/ColorSync/Profiles/sRGB Profile.icc"
    for name in ("source", "candidate"):
        magick("png:" + name + ".input", "-auto-orient", "-profile", profile,
               "-alpha", "off", "-depth", "8", name + ".png")
    source, candidate = [cv2.imread(name + ".png") for name in ("source", "candidate")]
    if source.shape[:2] != (sh, sw) or candidate.shape[:2] != (height, width):
        raise ValueError("Portrait dimensions disagree with project")
    with mp.solutions.face_mesh.FaceMesh(static_image_mode=True, max_num_faces=4,
                                        refine_landmarks=True, min_detection_confidence=.35) as mesh:
        a, n = detect(mesh, source)
        b, m = detect(mesh, candidate)
    support = list(correspondences(source, candidate, a, b))
    np.column_stack([a, b, support]).astype(np.float64).tofile("measurements")
    print(n, m)
    magick("source.png", "-resize", f"{width}x{height}!", "-depth", "8", "rgb:source.rgb")
    magick("candidate.png", "-depth", "8", "rgb:gen.rgb")
