// Snake, drawn into the frame buffer. Arrow keys or WASD steer, space starts
// again.

#include "machine.h"

#define CELL    10
#define COLUMNS (WIDTH / CELL)
#define ROWS    (HEIGHT / CELL)
#define CELLS   (COLUMNS * ROWS)

#define BACKGROUND 0x101418
#define WALL       0x2a323a
#define BODY       0x6fae8c
#define HEAD       0xa8d8bc
#define FOOD       0xd98c5f
#define LOST       0x8a4a4a

enum { KEY_W = 30, KEY_A = 43, KEY_S = 44, KEY_D = 45, KEY_SPACE = 70 };
enum { KEY_UP = 73, KEY_DOWN, KEY_LEFT, KEY_RIGHT };

struct point {
  int x, y;
};

struct point snake[CELLS];   // a ring; the head is at `head`
u32 head, length;
struct point direction, food;
u8 taken[ROWS][COLUMNS];
u32 random_state;
int lost;

static void fill(struct point at, u32 color) {
  for (int y = 0; y < CELL - 1; y++)
    for (int x = 0; x < CELL - 1; x++)
      FRAME_BUFFER[(at.y * CELL + y) * WIDTH + at.x * CELL + x] = color;
}

static u32 random(u32 below) {
  random_state ^= random_state << 13;
  random_state ^= random_state >> 17;
  random_state ^= random_state << 5;
  return random_state % below;
}

static void place_food(void) {
  do {
    food.x = random(COLUMNS);
    food.y = random(ROWS);
  } while (taken[food.y][food.x]);
  fill(food, FOOD);
}

static void restart(void) {
  for (u32 i = 0; i < WIDTH * HEIGHT; i++) FRAME_BUFFER[i] = BACKGROUND;
  for (int y = 0; y < ROWS; y++)
    for (int x = 0; x < COLUMNS; x++) {
      int wall = x == 0 || y == 0 || x == COLUMNS - 1 || y == ROWS - 1;
      taken[y][x] = wall;
      if (wall) fill((struct point){x, y}, WALL);
    }
  lost = 0;
  head = 3;
  length = 4;
  direction = (struct point){0, 0};
  for (int i = 0; i < 4; i++) {
    snake[i] = (struct point){8 + i, ROWS / 2};
    taken[ROWS / 2][8 + i] = 1;
    fill(snake[i], i == 3 ? HEAD : BODY);
  }
  place_food();
}

static void turn(int x, int y) {
  struct point neck = snake[(head + CELLS - 1) % CELLS];
  // Not straight back.
  if (snake[head].x + x == neck.x && snake[head].y + y == neck.y) return;
  direction = (struct point){x, y};
}

static void read_keys(void) {
  for (u32 event; (event = KEYBOARD);) {
    if (!(event & 0x8000)) continue;
    // When a key arrives is the only thing here that is not known beforehand.
    random_state += TIME | 1;
    switch (event & 0xff) {
      case KEY_UP: case KEY_W: turn(0, -1); break;
      case KEY_DOWN: case KEY_S: turn(0, 1); break;
      case KEY_LEFT: case KEY_A: turn(-1, 0); break;
      case KEY_RIGHT: case KEY_D: turn(1, 0); break;
      case KEY_SPACE: if (lost) restart(); break;
    }
  }
}

static void move(void) {
  struct point next = {snake[head].x + direction.x, snake[head].y + direction.y};
  int eats = next.x == food.x && next.y == food.y;
  if (!eats) {
    struct point tail = snake[(head + CELLS - length + 1) % CELLS];
    taken[tail.y][tail.x] = 0;
    fill(tail, BACKGROUND);
  }
  if (taken[next.y][next.x]) {
    lost = 1;
    fill(snake[head], LOST);
    return;
  }
  fill(snake[head], BODY);
  head = (head + 1) % CELLS;
  snake[head] = next;
  taken[next.y][next.x] = 1;
  fill(next, HEAD);
  if (eats) {
    length++;
    place_food();
  }
}

int main(void) {
  random_state = 2463534242;
  write_csr(mie, 1 << 7);
  restart();
  for (u32 frame = 0;; frame++) {
    read_keys();
    // It stays where it is until it is told where to go.
    int moves = direction.x || direction.y;
    if (moves && !lost && frame % 5 == 0) move();
    SCREEN_SYNC = 1;
    // Interrupts stay disabled, so this only sleeps until the next frame.
    set_timer(20 * MILLISECOND);
    wait_for_interrupt();
  }
}
