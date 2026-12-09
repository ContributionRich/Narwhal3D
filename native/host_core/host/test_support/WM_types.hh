#pragma once
// Minimal event shape for the standalone witness. Names match the pinned runtime's
// WM_types.hh / wm_event_types.hh, so the real build checks every name the shim uses.
#include <cstdint>
namespace blender {
enum wmEventType : int16_t {
  EVENT_NONE = 0x0000,
  LEFTMOUSE = 0x0001,
  MIDDLEMOUSE = 0x0002,
  RIGHTMOUSE = 0x0003,
  MOUSEMOVE = 0x0004,
  BUTTON4MOUSE = 0x0007,
  BUTTON5MOUSE = 0x0008,
  WHEELUPMOUSE = 0x000a,
  WHEELDOWNMOUSE = 0x000b,
  INBETWEEN_MOUSEMOVE = 0x0011,
  BUTTON6MOUSE = 0x0012,
  BUTTON7MOUSE = 0x0013,
  WHEELLEFTMOUSE = 0x0014,
  WHEELRIGHTMOUSE = 0x0015,
  EVT_ZEROKEY = 0x0030,
  EVT_NINEKEY = 0x0039,
  EVT_AKEY = 0x0061,
  EVT_ZKEY = 0x007a,
  EVT_LEFTARROWKEY = 0x0089,
  EVT_DOWNARROWKEY = 0x008a,
  EVT_RIGHTARROWKEY = 0x008b,
  EVT_UPARROWKEY = 0x008c,
  EVT_PAD0 = 0x0096,
  EVT_PAD9 = 0x009f,
  EVT_PADASTERKEY = 0x00a0,
  EVT_PADSLASHKEY = 0x00a1,
  EVT_PADMINUS = 0x00a2,
  EVT_PADENTER = 0x00a3,
  EVT_PADPLUSKEY = 0x00a4,
  EVT_INSERTKEY = 0x00a6,
  EVT_HOMEKEY = 0x00a7,
  EVT_PAGEUPKEY = 0x00a8,
  EVT_PAGEDOWNKEY = 0x00a9,
  EVT_ENDKEY = 0x00aa,
  EVT_OSKEY = 0x00ac,
  EVT_HYPER = 0x00b3,
  EVT_PADPERIOD = 0x00c7,
  EVT_LEFTCTRLKEY = 0x00d4,
  EVT_LEFTALTKEY = 0x00d5,
  EVT_RIGHTALTKEY = 0x00d6,
  EVT_RIGHTCTRLKEY = 0x00d7,
  EVT_RIGHTSHIFTKEY = 0x00d8,
  EVT_LEFTSHIFTKEY = 0x00d9,
  EVT_ESCKEY = 0x00da,
  EVT_TABKEY = 0x00db,
  EVT_RETKEY = 0x00dc,
  EVT_SPACEKEY = 0x00dd,
  EVT_LINEFEEDKEY = 0x00de,
  EVT_BACKSPACEKEY = 0x00df,
  EVT_DELKEY = 0x00e0,
  EVT_SEMICOLONKEY = 0x00e1,
  EVT_PERIODKEY = 0x00e2,
  EVT_COMMAKEY = 0x00e3,
  EVT_QUOTEKEY = 0x00e4,
  EVT_ACCENTGRAVEKEY = 0x00e5,
  EVT_MINUSKEY = 0x00e6,
  EVT_PLUSKEY = 0x00e7,
  EVT_SLASHKEY = 0x00e8,
  EVT_BACKSLASHKEY = 0x00e9,
  EVT_EQUALKEY = 0x00ea,
  EVT_LEFTBRACKETKEY = 0x00eb,
  EVT_RIGHTBRACKETKEY = 0x00ec,
  EVT_F1KEY = 0x012c,
  EVT_F23KEY = 0x0142,
  EVT_F24KEY = 0x0143,
};
enum wmEventModifierFlag : uint8_t {
  KM_SHIFT = (1 << 0),
  KM_CTRL = (1 << 1),
  KM_ALT = (1 << 2),
  KM_OSKEY = (1 << 3),
  KM_HYPER = (1 << 4),
};
enum { KM_NOTHING = 0, KM_PRESS = 1, KM_RELEASE = 2, KM_CLICK = 3, KM_DBL_CLICK = 4 };
enum eWM_EventFlag { WM_EVENT_IS_REPEAT = (1 << 1) };
struct wmEvent {
  wmEvent *next, *prev;
  wmEventType type;
  short val;
  int xy[2];
  int mval[2];
  char utf8_buf[6];
  wmEventModifierFlag modifier;
  eWM_EventFlag flag;
};
}
