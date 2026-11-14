# The portable ring core is shared with the ring firmware and the host tests (common/ring_core).
set(RING_CORE ${CMAKE_CURRENT_LIST_DIR}/../../../common/ring_core)
idf_component_register(
    SRCS gl_frame.c gl_calib.c gl_dev.c gl_button.c gl_store.c gl_ringlink.c gl_hid.c gl_stubs.c
         ${RING_CORE}/rc_proto.c ${RING_CORE}/rc_gesture.c ${RING_CORE}/rc_app.c
    INCLUDE_DIRS include ${RING_CORE}/include)
