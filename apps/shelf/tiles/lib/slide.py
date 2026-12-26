"""The rules of the sliding tiles. A board is its rows, one after the other."""
SIZE = 4


def _lines(way):
    """The places of each line, from the side the tiles go to."""
    for at in range(SIZE):
        line = [at * SIZE + x if way in ("left", "right") else x * SIZE + at for x in range(SIZE)]
        yield line if way in ("left", "up") else line[::-1]


def moved(board, way):
    """The board after a slide, and what came together."""
    out, won = list(board), 0
    for line in _lines(way):
        tiles = [board[at] for at in line if board[at]]
        made = []
        while tiles:
            one = tiles.pop(0)
            if tiles and tiles[0] == one:
                tiles.pop(0)
                one *= 2
                won += one
            made.append(one)
        for at, value in zip(line, made + [0] * SIZE):
            out[at] = value
    return out, won


def with_new(board, random):
    free = [at for at, value in enumerate(board) if not value]
    out = list(board)
    if free:
        out[random.choice(free)] = 4 if random.random() < 0.1 else 2
    return out


def start(random):
    return with_new(with_new([0] * SIZE * SIZE, random), random)


def stuck(board):
    return all(moved(board, way)[0] == list(board) for way in ("left", "right", "up", "down"))
