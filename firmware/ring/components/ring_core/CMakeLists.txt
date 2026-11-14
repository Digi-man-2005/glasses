set(RING_CORE ${CMAKE_CURRENT_LIST_DIR}/../../../../common/ring_core)
idf_component_register(
    SRCS ${RING_CORE}/rc_proto.c ${RING_CORE}/rc_gesture.c ${RING_CORE}/rc_app.c
    INCLUDE_DIRS ${RING_CORE}/include)
