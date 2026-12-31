# SPDX-License-Identifier: AGPL-3.0-or-later
# CMAKE_TOOLCHAIN_FILE of the Windows build: GDAL, PROJ and GEOS take the static C runtime, as
# Rust does with +crt-static. A cache variable, because GDAL unsets the normal one.
set(CMAKE_MSVC_RUNTIME_LIBRARY MultiThreaded CACHE STRING "")
