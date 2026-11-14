# Vendored CEVA SH-2 library (Apache-2.0), see VENDORED.md. Not modified.
idf_component_register(
    SRCS sh2.c shtp.c sh2_SensorValue.c sh2_util.c euler.c
    INCLUDE_DIRS .)
target_compile_options(${COMPONENT_LIB} PRIVATE -Wno-unused-but-set-variable -Wno-unused-variable -Wno-implicit-fallthrough)
