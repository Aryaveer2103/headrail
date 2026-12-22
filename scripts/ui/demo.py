"""Realistic repos for screenshots and tests. Nothing here is a real project."""

import datetime, pathlib, textwrap


def write(root, name, text):
    p = pathlib.Path(root) / name
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_bytes(text if isinstance(text, bytes) else textwrap.dedent(text).lstrip("\n").encode())


CART = '''
    import { Money } from "./money";
    import { Item } from "./types";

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

      get isEmpty() {
        return this.items.length === 0;
      }
    }
'''

CART_TEST = '''
    import { Cart } from "../src/cart";
    import { Money } from "../src/money";

    const tea = { sku: "tea", price: Money.of(4.5, "EUR"), count: 1 };

    describe("cart", () => {
      it("adds the same item once", () => {
        const cart = new Cart();
        cart.add(tea);
        cart.add(tea);
        expect(cart.total()).toEqual(Money.of(9, "EUR"));
      });

      it("removes an item", () => {
        const cart = new Cart();
        cart.add(tea);
        cart.remove("tea");
        expect(cart.isEmpty).toBe(true);
      });

      it("never charges a negative total", () => {
        const cart = new Cart();
        cart.add({ ...tea, count: -3 });
        expect(cart.total()).toEqual(Money.zero("EUR"));
      });
    });
'''


def shop(desk, name="tea-shop", server=True):
    """A small web shop with some history, a server, and two more branches."""
    root = desk.dir / "home/code" / name
    root.mkdir(parents=True)
    git = lambda *a: desk.git(*a, cwd=root)
    git("init", "-q")
    now = datetime.datetime.now(datetime.timezone.utc)

    def commit(days, message):
        desk.date = (now - datetime.timedelta(days=days)).strftime("%Y-%m-%dT%H:%M:%SZ")
        git("add", "-A")
        git("commit", "-qm", message)

    write(root, "README.md", "# Tea shop\n\nA small shop for loose leaf tea.\n")
    write(root, ".gitignore", "node_modules/\ndist/\n.env\n")
    write(root, "package.json", '{\n  "name": "tea-shop",\n  "version": "1.0.0",\n  "scripts": {\n    "test": "vitest"\n  },\n  "dependencies": {\n    "hono": "^4.6.0"\n  }\n}\n')
    commit(24, "Start the tea shop")
    write(root, "src/types.ts", 'import { Money } from "./money";\n\nexport interface Item {\n  sku: string;\n  price: Money;\n  count: number;\n}\n')
    write(root, "src/money.ts", 'export class Money {\n  constructor(readonly cents: number, readonly currency: string) {}\n\n  static zero(currency: string) {\n    return new Money(0, currency);\n  }\n\n  static of(amount: number, currency: string) {\n    return new Money(Math.round(amount * 100), currency);\n  }\n\n  plus(other: Money) {\n    return new Money(this.cents + other.cents, this.currency);\n  }\n\n  times(n: number) {\n    return new Money(this.cents * n, this.currency);\n  }\n}\n')
    commit(20, "Count money in whole cents")
    write(root, "src/cart.ts", CART)
    commit(15, "Add the cart")
    write(root, "tests/cart.test.ts", CART_TEST)
    commit(12, "Test the cart\n\nThe negative total happened to a real customer, so it has its own test.")
    write(root, "src/server.ts", 'import { Hono } from "hono";\nimport { Cart } from "./cart";\n\nconst app = new Hono();\nconst carts = new Map<string, Cart>();\n\napp.get("/cart/:id", (c) => {\n  const cart = carts.get(c.req.param("id")) ?? new Cart();\n  return c.json({ total: cart.total().cents });\n});\n\nexport default app;\n')
    write(root, "public/style.css", "body {\n  font-family: system-ui;\n  color: #223;\n}\n\n.cart {\n  padding: 12px;\n}\n")
    commit(6, "Serve the cart")
    git("tag", "v1.0.0")
    write(root, "README.md", "# Tea shop\n\nA small shop for loose leaf tea.\n\n## Run it\n\n    npm install\n    npm test\n")
    commit(2, "Explain how to run it")
    if server:
        bare = desk.dir / "server" / f"{name}.git"
        bare.parent.mkdir(exist_ok=True)
        desk.git("init", "-q", "--bare", str(bare), cwd=root)
        git("remote", "add", "origin", str(bare))
        git("push", "-qu", "origin", "main")
    git("branch", "gift-cards")
    git("branch", "fix-rounding")
    desk.date = ""
    return root


def edit(root):
    """Ordinary edits by a person."""
    p = root / "src/cart.ts"
    s = p.read_text()
    s = s.replace('  remove(sku: string) {\n    this.items = this.items.filter((i) => i.sku !== sku);\n  }\n', '  remove(sku: string) {\n    this.items = this.items.filter((i) => i.sku !== sku);\n  }\n\n  /** Removes everything, for example after the order was paid. */\n  clear() {\n    this.items = [];\n  }\n')
    s = s.replace('let sum = Money.zero("EUR");', 'let sum = Money.zero(this.currency);')
    s = s.replace("  private items: Item[] = [];\n", '  private items: Item[] = [];\n\n  constructor(private currency = "EUR") {}\n')
    p.write_text(s)
    write(root, "src/coupon.ts", 'export interface Coupon {\n  code: string;\n  percent: number;\n}\n\nexport function isValid(c: Coupon) {\n  return c.percent > 0 && c.percent <= 100;\n}\n')
    write(root, "public/style.css", "body {\n  font-family: system-ui;\n  color: #1c2330;\n}\n\n.cart {\n  padding: 16px;\n  border-radius: 8px;\n}\n")


def agent_steps(root):
    """What a careless coding agent might do, one file at a time. This is a simulation."""

    def cart():
        p = root / "src/cart.ts"
        s = p.read_text()
        s = s.replace("    return sum;\n", "    return this.discount ? sum.times(1 - this.discount / 100) : sum;\n")
        s = s.replace("  private items: Item[] = [];\n", "  private items: Item[] = [];\n  discount = 0;\n")
        p.write_text(s)

    def test():
        t = root / "tests/cart.test.ts"
        s = t.read_text()
        a = s.index('\n  it("never charges')
        t.write_text(s[:a] + "});\n")

    def discount():
        write(root, "src/discount.ts", 'import { Cart } from "./cart";\nimport { z } from "zod";\n\nconst Code = z.string().min(4).max(12);\n\nconst API_KEY = "sk-' + "live4f9a2c7be81d4e60" * 2 + '";\n\nexport async function applyDiscount(cart: Cart, code: string) {\n  const r = await fetch(`https://codes.example.com/${Code.parse(code)}`, {\n    headers: { authorization: `Bearer ${API_KEY}` },\n  });\n  cart.discount = (await r.json()).percent;\n}\n')

    def package():
        p = root / "package.json"
        p.write_text(p.read_text().replace('"hono": "^4.6.0"', '"hono": "^4.6.0",\n    "zod": "^3.23.8"'))

    return [("src/cart.ts", cart), ("package.json", package), ("src/discount.ts", discount), ("tests/cart.test.ts", test)]


def agent(root):
    """All of it at once."""
    for _, step in agent_steps(root):
        step()
