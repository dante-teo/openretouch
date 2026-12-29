#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
[[ $(uname -s) == Darwin ]] || exit 0
folder=$PWD/target/mini-v4
mkdir -p "$folder"
cd "$folder"
version=4.11.0
archive="opencv-$version.tar.gz"
if [[ ! -f "$archive" ]]; then
    curl -fLsS "https://codeload.github.com/opencv/opencv/tar.gz/refs/tags/$version" -o "$archive.part"
    mv "$archive.part" "$archive"
fi
echo "9a7c11f924eff5f8d8070e297b322ee68b9227e003fd600d4b8122198091665f  $archive" | shasum -a 256 -c -
if [[ ! -d opencv-$version ]]; then
    tar xf "$archive"
fi
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-11.0}"
cmake -S "opencv-$version" -B build -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_INSTALL_PREFIX="$folder/install" -DBUILD_LIST=core,imgproc,photo,imgcodecs \
    -DBUILD_SHARED_LIBS=OFF -DBUILD_TESTS=OFF -DBUILD_PERF_TESTS=OFF \
    -DBUILD_EXAMPLES=OFF -DBUILD_opencv_apps=OFF -DWITH_OPENCL=OFF \
    -DWITH_IPP=OFF -DWITH_ITT=OFF -DWITH_LAPACK=OFF -DCPU_DISPATCH= \
    -DBUILD_ZLIB=ON -DBUILD_JPEG=ON -DBUILD_PNG=ON -DWITH_OPENEXR=OFF \
    -DWITH_WEBP=OFF -DWITH_TIFF=OFF -DWITH_OPENJPEG=OFF -DWITH_JASPER=OFF \
    -DWITH_AVIF=OFF -DWITH_CAROTENE=OFF -DWITH_ADE=OFF -DWITH_PROTOBUF=OFF \
    -DWITH_FLATBUFFERS=OFF -DOPENCV_DOWNLOAD_PATH="$folder/downloads"
cmake --build build --target install --parallel "${CMAKE_BUILD_PARALLEL_LEVEL:-4}"
cp "opencv-$version/LICENSE" "$folder/install/share/licenses/opencv4/LICENSE"
