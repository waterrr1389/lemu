// A ball, a paddle and a wall of bricks.

#include "console.h"

#define WIDTH  400
#define HEIGHT 300
#define KEYS       (*(volatile unsigned *)0xa0000060)
#define FRAME_DONE (*(volatile unsigned *)0xa0000104)
#define pixels     ((volatile unsigned *)0xa1000000)

#define KEY_DOWN  0x8000
#define KEY_LEFT  75
#define KEY_RIGHT 76

#define ROWS         5
#define COLUMNS      10
#define BRICK_WIDTH  (WIDTH / COLUMNS)
#define BRICK_HEIGHT 14
#define WALL_TOP     30
#define BALL         6
#define PADDLE_WIDTH 64
#define PADDLE_TOP   (HEIGHT - 16)

#define NIGHT 0x12141a
#define LIGHT 0xe8eaf0

struct {
  int x, y, dx, dy;
} ball;
int paddle = (WIDTH - PADDLE_WIDTH) / 2;
int going_left, going_right;
unsigned char bricks[ROWS][COLUMNS];
int bricks_left;
int misses;

static const unsigned colors[ROWS] = {0xe06c75, 0xe5a06b, 0xe5c76b, 0x7fc08a, 0x6ba6e5};

NOINLINE static void draw_box(int x, int y, int width, int height, unsigned color) {
  for (int row = y; row < y + height; row++)
    for (int column = x; column < x + width; column++)
      pixels[row * WIDTH + column] = color;
}

static void draw_brick(int row, int column, unsigned color) {
  draw_box(column * BRICK_WIDTH + 1, WALL_TOP + row * BRICK_HEIGHT + 1,
           BRICK_WIDTH - 2, BRICK_HEIGHT - 2, color);
}

NOINLINE static void read_keys(void) {
  unsigned event;
  while ((event = KEYS)) {
    int down = !!(event & KEY_DOWN);
    unsigned key = event & ~KEY_DOWN;
    if (key == KEY_LEFT) going_left = down;
    if (key == KEY_RIGHT) going_right = down;
  }
}

NOINLINE static void move_paddle(void) {
  int to = paddle + 6 * (going_right - going_left);
  if (to < 0) to = 0;
  if (to > WIDTH - PADDLE_WIDTH) to = WIDTH - PADDLE_WIDTH;
  if (to == paddle) return;
  draw_box(paddle, PADDLE_TOP, PADDLE_WIDTH, 6, NIGHT);
  paddle = to;
}

static void serve(void) {
  ball.x = WIDTH / 2;
  ball.y = HEIGHT / 2;
  ball.dx = misses % 2 ? -2 : 2;
  ball.dy = 3;
}

NOINLINE static int hit_brick(int x, int y) {
  int row = (y - WALL_TOP) / BRICK_HEIGHT, column = x / BRICK_WIDTH;
  if (y < WALL_TOP || row >= ROWS || !bricks[row][column]) return 0;
  bricks[row][column] = 0;
  bricks_left--;
  draw_brick(row, column, NIGHT);
  print_text("bricks left: ");
  print_number(bricks_left);
  print_char('\n');
  return 1;
}

NOINLINE static void move_ball(void) {
  draw_box(ball.x, ball.y, BALL, BALL, NIGHT);
  int x = ball.x + ball.dx, y = ball.y + ball.dy;
  if (x < 0 || x > WIDTH - BALL) {
    ball.dx = -ball.dx;
    x = ball.x;
  }
  if (y < 0) {
    ball.dy = -ball.dy;
    y = ball.y;
  }
  int on_paddle = x + BALL > paddle && x < paddle + PADDLE_WIDTH;
  if (ball.dy > 0 && y + BALL >= PADDLE_TOP && on_paddle) {
    // The closer to its edge, the flatter the ball leaves the paddle.
    ball.dx = (x + BALL / 2 - paddle - PADDLE_WIDTH / 2) / 8;
    ball.dy = -ball.dy;
    y = PADDLE_TOP - BALL;
  }
  if (hit_brick(x + BALL / 2, y + (ball.dy > 0 ? BALL : 0))) ball.dy = -ball.dy;
  if (y > HEIGHT - BALL) {
    misses++;
    print_text("missed\n");
    serve();
    return;
  }
  ball.x = x;
  ball.y = y;
}

int main(void) {
  draw_box(0, 0, WIDTH, HEIGHT, NIGHT);
  for (int row = 0; row < ROWS; row++)
    for (int column = 0; column < COLUMNS; column++) {
      bricks[row][column] = 1;
      bricks_left++;
      draw_brick(row, column, colors[row]);
    }
  print_text("The left and right arrow keys move the paddle.\n");
  serve();
  unsigned long long frame = now();
  while (bricks_left) {
    read_keys();
    move_paddle();
    move_ball();
    draw_box(paddle, PADDLE_TOP, PADDLE_WIDTH, 6, LIGHT);
    draw_box(ball.x, ball.y, BALL, BALL, LIGHT);
    FRAME_DONE = 1;
    frame += 1000 * TICKS_PER_MS / 60;
    sleep_until(frame);
  }
  print_text("All gone, with ");
  print_number(misses);
  print_text(" missed.\n");
  return 0;
}
