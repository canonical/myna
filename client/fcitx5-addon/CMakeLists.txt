cmake_minimum_required(VERSION 3.16)
project(myna-fcitx5 LANGUAGES CXX)

set(MYNA_VERSION "0.0.0" CACHE STRING "The version fcitx5 lists, dev/version.sh's")

include(GNUInstallDirs)
find_package(Fcitx5Core REQUIRED)
find_package(Fcitx5Module REQUIRED COMPONENTS DBus)

add_library(myna-fcitx5 MODULE myna.cpp)
target_compile_features(myna-fcitx5 PRIVATE cxx_std_20)
target_compile_options(myna-fcitx5 PRIVATE -Wall -Wextra -Werror)
target_link_libraries(myna-fcitx5 PRIVATE Fcitx5::Core Fcitx5::Module::DBus)
set_target_properties(myna-fcitx5 PROPERTIES OUTPUT_NAME myna CXX_VISIBILITY_PRESET hidden)
configure_file(myna.conf.in myna.conf @ONLY)

install(TARGETS myna-fcitx5 DESTINATION "${FCITX_INSTALL_ADDONDIR}")
install(FILES "${CMAKE_CURRENT_BINARY_DIR}/myna.conf" DESTINATION "${FCITX_INSTALL_PKGDATADIR}/addon")
