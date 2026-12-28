"""The tea shop: one made-up project for all pictures, with a history of
several people. Nothing in it is a real project."""

import os, datetime, pathlib, textwrap, time


def write(root, name, text):
    p = pathlib.Path(root) / name
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(textwrap.dedent(text).lstrip("\n"))


CART = """
    import { Item } from "./types";
    import { Money } from "./money";

    /** Everything a customer wants to buy. */
    export class Cart {
      private items: Item[] = [];

      add(item: Item) {
        const same = this.items.find((i) => i.sku === item.sku);
        if (same) {
          same.count += item.count;
        } else {
          this.items.push({ ...item });
        }
      }

      remove(sku: string) {
        this.items = this.items.filter((i) => i.sku !== sku);
      }

      total(): Money {
        let sum = Money.zero("EUR");
        for (const item of this.items) {
          sum = sum.plus(item.price.times(item.count));
        }
        return sum;
      }

      count(sku: string) {
        const item = this.items.find((i) => i.sku === sku);
        if (!item) {
          return 0;
        }
        return item.count;
      }

      isEmpty() {
        return this.items.length == 0;
      }
    }
"""

TEST = """
    import { Cart } from "../src/cart";
    import { Money } from "../src/money";

    const tea = { sku: "tea", price: Money.of(4.5, "EUR"), count: 1 };

    describe("Cart", () => {
      let cart = new Cart();

      it("adds the same tea twice", () => {
        const cart = new Cart();
        cart.add(tea);
        cart.add(tea);
        expect(cart.count("tea")).toBe(2);
      });

      it("is empty after the last item is removed", () => {
        cart.remove("tea");
        expect(cart.isEmpty()).toBe(true);
      });

      it("never charges a negative total", () => {
        const cart = new Cart();
        cart.add({ ...tea, count: -3 });
        expect(cart.total()).toEqual(Money.zero("EUR"));
      });
    });
"""

CHECKOUT = """
    /**
     * From a full cart to a paid order.
     *
     * Money is always counted in whole cents, so nothing gets lost
     * when an order is split.
     */
    import { Money } from "./money";
    import { Payment, pay } from "./payment";
    import { Rates } from "./rates";
    import { Item } from "./types";

    import { Cart } from "./cart";

    export async function checkout(cart: Cart) {
      const due = cart.total();
      return pay(due);
    }

    export function shipping(cart: Cart) {
      if (cart.isEmpty()) {
        return Money.zero("EUR");
      }
      return Rates.for(cart.country);
    }

    function receipt(cart: Cart, paid?: Payment) {
      return { id: cart.id, paid, at: Date.now() };
    }
"""

GIFT = """
    import { Money } from "./money";
    import { cards } from "./store";

    export async function redeem(code: string, due: Money) {
      const card = await cards.find(code);
      if (!card) {
        throw new Error("No card with this code");
      }
      // Never take more than the order costs.
      const used = Money.min(card.left, due);
      await cards.take(code, used);
      return { used, left: card.left.minus(used) };
    }

    export async function balance(code: string) {
      const card = await cards.find(code);
      return card?.left ?? Money.zero("EUR");
    }
"""

GIFT_TEST = """
    import { redeem } from "../src/gift";
    import { Money } from "../src/money";
    import { cards } from "../src/store";

    describe("gift cards", () => {
      it("pays for a part of the order", async () => {
        await cards.put("A1", Money.of(5, "EUR"));
        const r = await redeem("A1", Money.of(12, "EUR"));
        expect(r.used).toEqual(Money.of(5, "EUR"));
      });

      it("keeps what is left", async () => {
        await cards.put("A2", Money.of(20, "EUR"));
        const r = await redeem("A2", Money.of(12, "EUR"));
        expect(r.left).toEqual(Money.of(8, "EUR"));
      });
    });
"""

MONEY = """
    export class Money {
      constructor(readonly cents: number, readonly currency: string) {}

      static zero(currency: string) {
        return new Money(0, currency);
      }

      static of(amount: number, currency: string) {
        return new Money(Math.round(amount * 100), currency);
      }

      plus(other: Money) {
        return new Money(this.cents + other.cents, this.currency);
      }

      times(n: number) {
        return new Money(this.cents * n, this.currency);
      }
    }
"""

STYLE = """
    body {
      font-family: system-ui;
      color: #222233;
      background: #ffffff;
    }

    .cart {
      padding: 12px;
      border: 1px solid #dddddd;
    }
"""

PACKAGE = """
    {
      "name": "tea-shop",
      "version": "1.0.0",
      "type": "module",
      "scripts": {
        "dev": "vite",
        "test": "vitest",
        "build": "vite build"
      },
      "devDependencies": {
        "vitest": "^3.0.0"
      },
      "dependencies": {
        "hono": "^4.6.0"
      }
    }
"""

SAM, LEA, MIA = ("Sam Doe", "sam@example.com"), ("Lea Tran", "lea@example.com"), ("Mia Kern", "mia@example.com")


# The frame that GTK draws when there is no compositor.
FRAME = 5


def begin(d, root, wait):
    """Opens the shop in a window that fills the whole display."""
    # Like a tiled window: no frame, and only the button to close it.
    f = d.dir / "home/.config/gtk-4.0/settings.ini"
    f.parent.mkdir(parents=True, exist_ok=True)
    f.write_text("[Settings]\ngtk-decoration-layout=:close\ngtk-font-rendering=manual\ngtk-hint-font-metrics=false\n")
    d.start(root, wait=wait)
    d.x.fill(*d.size, edge=FRAME * d.scale)
    time.sleep(0.5)


AGENTS = ("claude", "codex", "gemini", "opencode", "cursor-agent", "copilot", "aider", "amp")


def fake_agents(d, **scripts):
    """Puts a script in the place of every agent, so that no test can ever
    start a real one, and a "terminal" that only runs what it is given."""
    b = d.dir / "bin"
    b.mkdir()
    terminal = 'printf "%s|" "$PWD" "$@" >>"$HOME/started"; echo >>"$HOME/started"\n[ $# = 0 ] || exec "$@"'
    for n, script in {**dict.fromkeys(AGENTS, "exit 0"), "xdg-terminal-exec": terminal, **scripts}.items():
        (b / n).write_text(f"#!/bin/sh\n{script}\n")
        (b / n).chmod(0o755)
    d.env["PATH"] = f"{b}:{os.environ['PATH']}"


def shop(desk, name="tea-shop", gifts=True):
    """The history. Without `gifts` it ends before the two newest commits."""
    root = desk.dir / "home/code" / name
    root.mkdir(parents=True)
    now = datetime.datetime.now(datetime.timezone.utc)
    env = dict(desk.env)

    def git(*a):
        desk.env = env
        try:
            return desk.git(*a, cwd=root)
        finally:
            desk.env = env

    def commit(who, message, **ago):
        desk.date = (now - datetime.timedelta(**ago)).strftime("%Y-%m-%dT%H:%M:%SZ")
        git("add", "-A")
        git("-c", f"user.name={who[0]}", "-c", f"user.email={who[1]}", "commit", "-qm", message)

    def merge(branch, message, **ago):
        desk.date = (now - datetime.timedelta(**ago)).strftime("%Y-%m-%dT%H:%M:%SZ")
        git("merge", "-q", "--no-ff", "-m", message, branch)

    git("init", "-q")
    write(root, "README.md", "# Tea shop\n\nA small shop for loose leaf tea.\n")
    write(root, ".gitignore", "node_modules/\ndist/\n.env\n")
    commit(SAM, "Start the tea shop", days=29)
    write(root, "package.json", PACKAGE)
    commit(SAM, "Choose TypeScript", days=28)
    write(root, "public/menu.html", "<h1>Tea</h1>\n<ul id=\"menu\"></ul>\n")
    commit(LEA, "Draw the first menu", days=27)
    write(root, "src/money.ts", MONEY)
    write(root, "src/types.ts", 'import { Money } from "./money";\n\nexport interface Item {\n  sku: string;\n  price: Money;\n  count: number;\n}\n')
    commit(SAM, "Count money in whole cents", days=25)
    write(root, "src/cart.ts", CART)
    commit(SAM, "Add the cart", days=20)
    write(root, "tests/cart.test.ts", TEST)
    commit(MIA, "Test the cart\n\nThe negative total happened to a real order, so it has its own test.", days=12)
    write(root, "src/checkout.ts", CHECKOUT)
    write(root, "public/style.css", STYLE)
    commit(SAM, "Serve the cart", days=6)
    git("tag", "v1.0.0")
    write(root, "README.md", "# Tea shop\n\nA small shop for loose leaf tea.\n\n## Run it\n\n    npm install\n    npm test\n")
    commit(SAM, "Explain how to run it", days=2, hours=2)
    git("switch", "-qc", "gift-wrap")
    write(root, "src/wrap.ts", "export const papers = [\"plain\", \"stars\"];\n")
    commit(LEA, "Wrap a gift", days=1, hours=6)
    git("switch", "-qc", "search", "main")
    write(root, "src/search.ts", "export const byName = (q: string) => (t: { name: string }) => t.name.includes(q);\n")
    commit(MIA, "Search by name", days=1, hours=4)
    git("switch", "-q", "gift-wrap")
    write(root, "src/wrap.ts", "export const papers = [\"plain\", \"stars\"];\n\nexport const choose = (n: number) => papers[n % papers.length];\n")
    commit(LEA, "Choose the paper", days=1, hours=2)
    git("switch", "-q", "main")
    merge("gift-wrap", "Merge gift-wrap", hours=5)
    git("switch", "-q", "search")
    write(root, "src/price.ts", "export const under = (cents: number) => (t: { cents: number }) => t.cents <= cents;\n")
    commit(MIA, "Search by price", hours=3)
    git("switch", "-qc", "faster-start", "main")
    write(root, "public/lazy.js", "for (const i of document.images) i.loading = \"lazy\";\n")
    commit(LEA, "Load pictures later", hours=2)
    git("switch", "-q", "main")
    merge("search", "Merge search", hours=1)
    bare = desk.dir / "server" / f"{name}.git"
    bare.parent.mkdir(exist_ok=True)
    desk.git("init", "-q", "--bare", str(bare), cwd=root)
    git("remote", "add", "origin", str(bare))
    git("push", "-qu", "origin", "main")
    # On the server gift-wrap has one commit more.
    tree = git("rev-parse", "gift-wrap^{tree}").strip()
    more = git("commit-tree", tree, "-p", "gift-wrap", "-m", "Try gold paper").strip()
    git("push", "-q", "origin", f"{more}:refs/heads/gift-wrap")
    git("branch", "-q", "--set-upstream-to=origin/gift-wrap", "gift-wrap")
    git("push", "-q", "origin", "faster-start")
    git("fetch", "-q")
    # In History it would be one more line, so only the name is known here.
    if gifts:
        write(root, "src/gift.ts", GIFT)
        write(root, "tests/gift.test.ts", GIFT_TEST)
        p = root / "src/checkout.ts"
        p.write_text(p.read_text().replace('import { Cart } from "./cart";\n', 'import { Cart } from "./cart";\nimport { redeem } from "./gift";\n').replace(
            "  return pay(due);\n", "  if (!cart.giftCode) {\n    return pay(due);\n  }\n  const card = await redeem(cart.giftCode, due);\n  return pay(due.minus(card.used));\n"))
        commit(SAM, "Add gift cards\n\nA card can pay for a part of the order.", minutes=24)
        p = root / "src/wrap.ts"
        p.write_text(p.read_text().replace('"plain"', '"simple"'))
        commit(SAM, "Fix a typo in gift wrap", minutes=2)
    desk.date = ""
    return root


def edits(root):
    """Ordinary edits by a person: the shop empties the cart after an order."""
    p = root / "src/cart.ts"
    s = p.read_text()
    s = s.replace("  private items: Item[] = [];\n", '  private items: Item[] = [];\n\n  constructor(private currency = "EUR") {}\n')
    s = s.replace("  total(): Money {\n", "  /** Removes everything, for example after the order was paid. */\n  clear() {\n    this.items = [];\n  }\n\n  total(): Money {\n")
    s = s.replace('Money.zero("EUR")', "Money.zero(this.currency)")
    s = s.replace("  isEmpty() {\n    return this.items.length == 0;\n", "  isEmpty(): boolean {\n\n    const left = this.items.filter((i) => i.count > 0);\n    return left.length === 0;\n")
    p.write_text(s)
    write(root, "src/coupon.ts", 'import { Money } from "./money";\n\nexport interface Coupon {\n  code: string;\n  percent: number;\n}\n\nexport function apply(c: Coupon, total: Money) {\n  const off = Math.min(c.percent, 100);\n  return total.times(1 - off / 100);\n}\n')
    p = root / "public/style.css"
    p.write_text(p.read_text().replace("#222233", "#1c2330").replace("#ffffff", "#fcfcfa").replace("12px", "16px").replace("#dddddd", "#d8d8d0"))
    p = root / "tests/cart.test.ts"
    p.write_text(p.read_text().replace("  let cart = new Cart();\n", '  let cart = new Cart("EUR");\n  afterEach(() => cart.clear());\n'))


def agent(root):
    """What a careless coding agent might do. This is a simulation."""
    p = root / "package.json"
    p.write_text(p.read_text().replace('"hono": "^4.6.0"', '"hono": "^4.6.0",\n    "zod": "^3.23.8"'))
    p = root / "src/cart.ts"
    p.write_text(p.read_text().replace("  private items: Item[] = [];\n", "  private items: Item[] = [];\n  discount = 0;\n").replace("    return sum;\n", "    return sum.times(1 - this.discount / 100);\n"))
    # In two pieces, so that nobody takes it for a real key.
    key = "sk-" + "live4f9a2c7be81d4e60" * 2
    write(root, "src/discount.ts", 'import { z } from "zod";\n\nconst API_KEY = "' + key + '";\nconst Code = z.string().min(4).max(12);\n\nexport async function discount(code: string) {\n  const url = `https://codes.example.com/${Code.parse(code)}`;\n  const r = await fetch(url, {\n    headers: { authorization: `Bearer ${API_KEY}` },\n  });\n  const answer = await r.json();\n  return answer.percent;\n}\n')
    p = root / "tests/cart.test.ts"
    s = p.read_text()
    a = s.index('\n  it("never charges')
    p.write_text(s[:a] + "});\n")


def claude(root):
    """One agent's idea of gift cards."""
    p = root / "src/checkout.ts"
    s = p.read_text().replace('import { Cart } from "./cart";\n', 'import { Cart } from "./cart";\nimport { redeem } from "./gift";\n')
    p.write_text(s.replace("  const due = cart.total();\n  return pay(due);\n", textwrap.dedent("""\
          let due = cart.total();
          if (cart.giftCode) {
            // A card can pay for a part of the order.
            const card = await redeem(cart.giftCode, due);
            due = due.minus(card.used);
          }
          if (due.isZero()) {
            return receipt(cart);
          }
          const paid = await pay(due);
          return receipt(cart, paid);
        """).replace("\n", "\n  ").rstrip(" ").replace("let due", "  let due", 1)))
    write(root, "src/gift.ts", textwrap.dedent(GIFT).lstrip("\n") + "\nexport async function isKnown(code: string) {\n  const card = await cards.find(code);\n  return card !== undefined;\n}\n")
    p = root / "tests/cart.test.ts"
    p.write_text(p.read_text().replace('    });\n    });\n', "").replace("\n});\n", '\n\n  it("takes a gift card", async () => {\n    const cart = new Cart();\n    cart.add(tea);\n    cart.giftCode = "A1";\n    const r = await checkout(cart);\n    expect(r.paid).toBeUndefined();\n  });\n});\n'))
    readme(root)


def codex(root):
    """And another one's."""
    p = root / "src/checkout.ts"
    p.write_text(p.read_text().replace("  const due = cart.total();\n  return pay(due);\n", '  const gift = cart.giftValue ?? Money.zero("EUR");\n  const due = cart.total().minus(gift);\n  if (due.isNegative()) {\n    throw new Error("Gift card is too large");\n  }\n  await pay(due);\n  return receipt(cart);\n'))
    p = root / "tests/cart.test.ts"
    s = p.read_text()
    a = s.index('\n  it("never charges')
    p.write_text(s[:a] + "});\n")
    readme(root)


def readme(root):
    p = root / "README.md"
    p.write_text(p.read_text() + "\nGift cards work at the checkout.\n")
