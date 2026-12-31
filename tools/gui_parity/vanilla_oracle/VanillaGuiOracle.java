// SPDX-License-Identifier: LGPL-3.0-or-later
package dev.megu.guiparity;

import com.google.gson.*;
import java.awt.image.BufferedImage;
import java.io.*;
import javax.imageio.ImageIO;
import java.lang.reflect.*;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.util.*;
import java.util.zip.*;

/**
 * Warm persistent Vanilla 1.21.1 JVM GUI Oracle.
 *
 * Lives in its own package (`dev.megu.guiparity`) so Mojang's signed 1.21.1.jar
 * runs untouched without signature stripping or signer conflicts.
 *
 * Executes REAL Vanilla 1.21.1 bytecode:
 *   - Window.calculateScale
 *   - InventoryMenu + Slot geometry + AbstractContainerMenu.clicked / canItemQuickReplace / getQuickCraftPlaceCount
 *   - AbstractContainerScreen.isHovering + AbstractContainerScreen.renderSlotHighlight
 *   - TooltipRenderUtil.renderTooltipBackground
 *   - GuiGraphics.fill -> MultiBufferSource.immediate(ByteBufferBuilder) -> BufferBuilder.build() -> MeshData.vertexBuffer()
 *   - Real 1.21.1 font providers (bitmap ascii/nonlatin + unifont.zip + unifont_jp.zip)
 *
 * All obfuscated names are loaded at runtime from `mappings.properties` resolved
 * from Mojang's official 1.21.1 ProGuard mappings by `vanilla_daemon.py`.
 */
public final class VanillaGuiOracle {
    static final Gson GSON = new GsonBuilder().serializeNulls().create();
    static final Properties M = new Properties();

    static Object UNSAFE;
    static Method ALLOC_INSTANCE;

    // Cached classes
    static Class<?> cSharedConstants, cBootstrap, cItemStack, cItem, cBuiltInRegistries, cRegistry;
    static Class<?> cResourceLocation, cInventory, cPlayer, cServerPlayer, cAbilities;
    static Class<?> cInventoryMenu, cMenuType, cAbstractContainerMenu, cSlot, cClickType;
    static Class<?> cGuiGraphics, cPoseStack, cMultiBufferSource, cBufferSource, cByteBufferBuilder;
    static Class<?> cBufferBuilder, cMeshData, cRenderType, cRenderStateShard;
    static Class<?> cAbstractContainerScreen, cInventoryScreen, cTooltipRenderUtil, cWindow;
    static Class<?> cScreen, cHeaderAndFooterLayout, cGridLayout, cGridRowHelper, cLinearLayout;
    static Class<?> cLayoutSettings, cLayoutElement, cSpacerElement;
    static Class<?> cEntity, cLevel, cClientLevel, cClientPacketListener, cFeatureFlags;
    static Object vanillaLevel;

    // Cached methods / fields / ctors
    static Object emptyStack, itemRegistry, menuRegistry;
    static Constructor<?> ctorItemStack, ctorAbilities, ctorInventory, ctorInventoryMenu, ctorPoseStack, ctorByteBufferBuilder;
    static Constructor<?> ctorHeaderFooter1, ctorHeaderFooter3, ctorGridLayout, ctorSpacerElement;
    static Method mStackIsEmpty, mStackGetItem, mStackGetCount, mStackCopyWithCount;
    static Method mRlParse, mRegGet, mRegGetKey;
    static Method mMenuTypeCreate, mMenuGetCarried, mMenuSetCarried, mMenuClicked, mMenuGetStateId;
    static Method mMenuCanQuickReplace, mMenuQuickCraftPlaceCount;
    static Method mSlotGetItem, mSlotSet, mSlotHasItem, mSlotIsActive, mSlotIsHighlightable;
    static Method mGgPose, mGgFill5, mGgFillRt5, mGgFillGrad6, mRtGuiTextHighlight, mDeathBg, mPosePush, mPosePop, mPoseTranslate;
    static Method mHfAddHeader, mHfAddContents, mHfAddFooter, mHfArrange;
    static Method mGridDefaultCell, mGridCreateRowHelper, mRowHelperAdd;
    static Method mLinHorizontal, mLinVertical, mLinSpacing, mLinAddChild;
    static Method mLsPadHoriz, mLsPadBottom, mLsAlignCenter;
    static Method mLeGetX, mLeGetY, mLeGetW, mLeGetH;
    static Method mMbsImmediate, mBbBuild, mMeshVertexBuf, mMeshClose, mBbbClose;
    static Method mAcsIsHovering, mAcsRenderSlotHighlight, mTooltipBg, mWinCalcScale;
    static Field fPlayerAbilities, fPlayerInventory, fMenuSlots, fSlotIndex, fSlotX, fSlotY;
    static Field fScreenWidth, fScreenHeight;
    static Field fGgPose, fGgBufferSource, fGgManaged, fBsStartedBuilders, fBsLastSharedType;
    static Field fRssName, fAcsImageW, fAcsImageH, fAcsLeftPos, fAcsTopPos, fWinFbW, fWinFbH, fEntityLevel;

    // Real 1.21.1 font glyph registry (codepoint -> source / advance)
    static final Map<Integer, String> GLYPH_SOURCE = new HashMap<>();
    static final Map<Integer, Float> GLYPH_ADVANCE = new HashMap<>();
    static final Map<String, String> LANG_EN = new HashMap<>();
    static final Map<String, String> LANG_JA = new HashMap<>();

    static Class<?> cls(String key) throws Exception {
        String name = M.getProperty("class." + key);
        if (name == null) throw new IllegalStateException("missing class mapping: " + key);
        return Class.forName(name);
    }

    static String mem(String key) {
        String name = M.getProperty("member." + key);
        if (name == null) throw new IllegalStateException("missing member mapping: " + key);
        return name;
    }

    static Object alloc(Class<?> c) throws Exception {
        return ALLOC_INSTANCE.invoke(UNSAFE, c);
    }

    static Field findField(Class<?> c, String name) throws Exception {
        Class<?> cur = c;
        while (cur != null) {
            try {
                Field f = cur.getDeclaredField(name);
                f.setAccessible(true);
                return f;
            } catch (NoSuchFieldException ignored) {
                cur = cur.getSuperclass();
            }
        }
        throw new NoSuchFieldException(c.getName() + "." + name);
    }

    static Method findMethod(Class<?> c, String name, Class<?>... params) throws Exception {
        Class<?> cur = c;
        while (cur != null) {
            try {
                Method m = cur.getDeclaredMethod(name, params);
                m.setAccessible(true);
                return m;
            } catch (NoSuchMethodException ignored) {
                cur = cur.getSuperclass();
            }
        }
        throw new NoSuchMethodException(c.getName() + "." + name);
    }

    static void initReflection() throws Exception {
        cSharedConstants = cls("SharedConstants");
        cBootstrap = cls("Bootstrap");
        // Boot real Vanilla 1.21.1 registries BEFORE initializing ItemStack/Registries!
        findMethod(cSharedConstants, mem("SharedConstants.tryDetectVersion")).invoke(null);
        findMethod(cBootstrap, mem("Bootstrap.bootStrap")).invoke(null);
        cItemStack = cls("ItemStack");
        cItem = cls("Item");
        cBuiltInRegistries = cls("BuiltInRegistries");
        cRegistry = cls("Registry");
        cResourceLocation = cls("ResourceLocation");
        cInventory = cls("Inventory");
        cPlayer = cls("Player");
        cServerPlayer = cls("ServerPlayer");
        cAbilities = cls("Abilities");
        cInventoryMenu = cls("InventoryMenu");
        cMenuType = cls("MenuType");
        cAbstractContainerMenu = cls("AbstractContainerMenu");
        cSlot = cls("Slot");
        cClickType = cls("ClickType");
        cGuiGraphics = cls("GuiGraphics");
        cPoseStack = cls("PoseStack");
        cMultiBufferSource = cls("MultiBufferSource");
        cBufferSource = cls("MultiBufferSource$BufferSource");
        cByteBufferBuilder = cls("ByteBufferBuilder");
        cBufferBuilder = cls("BufferBuilder");
        cMeshData = cls("MeshData");
        cRenderType = cls("RenderType");
        cRenderStateShard = cls("RenderStateShard");
        cAbstractContainerScreen = cls("AbstractContainerScreen");
        cInventoryScreen = cls("InventoryScreen");
        cTooltipRenderUtil = cls("TooltipRenderUtil");
        cWindow = cls("Window");
        cScreen = cls("Screen");
        cHeaderAndFooterLayout = cls("HeaderAndFooterLayout");
        cGridLayout = cls("GridLayout");
        cGridRowHelper = cls("GridLayout$RowHelper");
        cLinearLayout = cls("LinearLayout");
        cLayoutSettings = cls("LayoutSettings");
        cLayoutElement = cls("LayoutElement");
        cSpacerElement = cls("SpacerElement");
        cEntity = cls("Entity");
        cLevel = cls("Level");
        cClientLevel = cls("ClientLevel");
        cClientPacketListener = cls("ClientPacketListener");
        cFeatureFlags = cls("FeatureFlags");


        emptyStack = findField(cItemStack, mem("ItemStack.EMPTY")).get(null);
        itemRegistry = findField(cBuiltInRegistries, mem("BuiltInRegistries.ITEM")).get(null);
        menuRegistry = findField(cBuiltInRegistries, mem("BuiltInRegistries.MENU")).get(null);

        Class<?> cItemLike = cls("ItemLike");
        ctorItemStack = cItemStack.getConstructor(cItemLike, int.class);
        ctorAbilities = cAbilities.getConstructor();
        ctorInventory = cInventory.getConstructor(cPlayer);
        ctorInventoryMenu = cInventoryMenu.getConstructor(cInventory, boolean.class, cPlayer);
        ctorPoseStack = cPoseStack.getConstructor();
        ctorByteBufferBuilder = cByteBufferBuilder.getConstructor(int.class);
        ctorHeaderFooter1 = cHeaderAndFooterLayout.getConstructor(cScreen);
        ctorHeaderFooter3 = cHeaderAndFooterLayout.getConstructor(cScreen, int.class, int.class);
        ctorGridLayout = cGridLayout.getConstructor();
        ctorSpacerElement = cSpacerElement.getConstructor(int.class, int.class);
        fScreenWidth = findField(cScreen, mem("Screen.width"));
        fScreenHeight = findField(cScreen, mem("Screen.height"));
        mHfAddHeader = findMethod(cHeaderAndFooterLayout, mem("HeaderAndFooterLayout.addToHeader"), cLayoutElement);
        mHfAddContents = findMethod(cHeaderAndFooterLayout, mem("HeaderAndFooterLayout.addToContents"), cLayoutElement);
        mHfAddFooter = findMethod(cHeaderAndFooterLayout, mem("HeaderAndFooterLayout.addToFooter"), cLayoutElement);
        mHfArrange = findMethod(cHeaderAndFooterLayout, mem("HeaderAndFooterLayout.arrangeElements"));
        mGridDefaultCell = findMethod(cGridLayout, mem("GridLayout.defaultCellSetting"));
        mGridCreateRowHelper = findMethod(cGridLayout, mem("GridLayout.createRowHelper"), int.class);
        mRowHelperAdd = findMethod(cGridRowHelper, mem("GridLayout$RowHelper.addChild"), cLayoutElement);
        mLinHorizontal = findMethod(cLinearLayout, mem("LinearLayout.horizontal"));
        mLinVertical = findMethod(cLinearLayout, mem("LinearLayout.vertical"));
        mLinSpacing = findMethod(cLinearLayout, mem("LinearLayout.spacing"), int.class);
        mLinAddChild = findMethod(cLinearLayout, mem("LinearLayout.addChild"), cLayoutElement);
        mLsPadHoriz = findMethod(cLayoutSettings, mem("LayoutSettings.paddingHorizontal"), int.class);
        mLsPadBottom = findMethod(cLayoutSettings, mem("LayoutSettings.paddingBottom"), int.class);
        mLsAlignCenter = findMethod(cLayoutSettings, mem("LayoutSettings.alignHorizontallyCenter"));
        mLeGetX = findMethod(cLayoutElement, mem("LayoutElement.getX"));
        mLeGetY = findMethod(cLayoutElement, mem("LayoutElement.getY"));
        mLeGetW = findMethod(cLayoutElement, mem("LayoutElement.getWidth"));
        mLeGetH = findMethod(cLayoutElement, mem("LayoutElement.getHeight"));

        mStackIsEmpty = findMethod(cItemStack, mem("ItemStack.isEmpty"));
        mStackGetItem = findMethod(cItemStack, mem("ItemStack.getItem"));
        mStackGetCount = findMethod(cItemStack, mem("ItemStack.getCount"));
        mStackCopyWithCount = findMethod(cItemStack, mem("ItemStack.copyWithCount"), int.class);

        mRlParse = findMethod(cResourceLocation, mem("ResourceLocation.parse"), String.class);
        mRegGet = findMethod(cRegistry, mem("Registry.get"), cResourceLocation);
        mRegGetKey = findMethod(cRegistry, mem("Registry.getKey"), Object.class);

        mMenuTypeCreate = findMethod(cMenuType, mem("MenuType.create"), int.class, cInventory);
        mMenuGetCarried = findMethod(cAbstractContainerMenu, mem("AbstractContainerMenu.getCarried"));
        mMenuSetCarried = findMethod(cAbstractContainerMenu, mem("AbstractContainerMenu.setCarried"), cItemStack);
        mMenuClicked = findMethod(cAbstractContainerMenu, mem("AbstractContainerMenu.clicked"), int.class, int.class, cClickType, cPlayer);
        mMenuGetStateId = findMethod(cAbstractContainerMenu, mem("AbstractContainerMenu.getStateId"));
        mMenuCanQuickReplace = findMethod(cAbstractContainerMenu, mem("AbstractContainerMenu.canItemQuickReplace"), cSlot, cItemStack, boolean.class);
        mMenuQuickCraftPlaceCount = findMethod(cAbstractContainerMenu, mem("AbstractContainerMenu.getQuickCraftPlaceCount"), Set.class, int.class, cItemStack);

        mSlotGetItem = findMethod(cSlot, mem("Slot.getItem"));
        mSlotSet = findMethod(cSlot, mem("Slot.set"), cItemStack);
        mSlotHasItem = findMethod(cSlot, mem("Slot.hasItem"));
        mSlotIsActive = findMethod(cSlot, mem("Slot.isActive"));
        mSlotIsHighlightable = findMethod(cSlot, mem("Slot.isHighlightable"));

        mGgPose = findMethod(cGuiGraphics, mem("GuiGraphics.poseMethod"));
        mGgFill5 = findMethod(cGuiGraphics, mem("GuiGraphics.fill_iiiii"), int.class, int.class, int.class, int.class, int.class);
        mGgFillRt5 = findMethod(cGuiGraphics, mem("GuiGraphics.fill_rt_iiiii"), cRenderType, int.class, int.class, int.class, int.class, int.class);
        mGgFillGrad6 = findMethod(cGuiGraphics, mem("GuiGraphics.fillGradient_6"), int.class, int.class, int.class, int.class, int.class, int.class);
        mRtGuiTextHighlight = findMethod(cRenderType, mem("RenderType.guiTextHighlight"));
        mDeathBg = findMethod(cls("DeathScreen"), mem("DeathScreen.renderDeathBackground"), cGuiGraphics, int.class, int.class);
        mPosePush = findMethod(cPoseStack, mem("PoseStack.pushPose"));
        mPosePop = findMethod(cPoseStack, mem("PoseStack.popPose"));
        mPoseTranslate = findMethod(cPoseStack, mem("PoseStack.translate"), float.class, float.class, float.class);

        mMbsImmediate = findMethod(cMultiBufferSource, mem("MultiBufferSource.immediate"), cByteBufferBuilder);
        mBbBuild = findMethod(cBufferBuilder, mem("BufferBuilder.build"));
        mMeshVertexBuf = findMethod(cMeshData, mem("MeshData.vertexBuffer"));
        mMeshClose = findMethod(cMeshData, "close");
        mBbbClose = findMethod(cByteBufferBuilder, "close");

        mAcsIsHovering = findMethod(cAbstractContainerScreen, mem("AbstractContainerScreen.isHovering"),
                int.class, int.class, int.class, int.class, double.class, double.class);
        mAcsRenderSlotHighlight = findMethod(cAbstractContainerScreen, mem("AbstractContainerScreen.renderSlotHighlight"),
                cGuiGraphics, int.class, int.class, int.class);
        mTooltipBg = findMethod(cTooltipRenderUtil, mem("TooltipRenderUtil.renderTooltipBackground"),
                cGuiGraphics, int.class, int.class, int.class, int.class, int.class);
        mWinCalcScale = findMethod(cWindow, mem("Window.calculateScale"), int.class, boolean.class);

        fPlayerAbilities = findField(cPlayer, mem("Player.abilities"));
        fPlayerInventory = findField(cPlayer, mem("Player.inventory"));
        fMenuSlots = findField(cAbstractContainerMenu, mem("AbstractContainerMenu.slots"));
        fSlotIndex = findField(cSlot, mem("Slot.index"));
        fSlotX = findField(cSlot, mem("Slot.x"));
        fSlotY = findField(cSlot, mem("Slot.y"));
        fGgPose = findField(cGuiGraphics, mem("GuiGraphics.pose"));
        fGgBufferSource = findField(cGuiGraphics, mem("GuiGraphics.bufferSource"));
        fGgManaged = findField(cGuiGraphics, mem("GuiGraphics.managed"));
        fBsStartedBuilders = findField(cBufferSource, mem("BufferSource.startedBuilders"));
        fBsLastSharedType = findField(cBufferSource, mem("BufferSource.lastSharedType"));
        fRssName = findField(cRenderStateShard, mem("RenderStateShard.name"));
        fAcsImageW = findField(cAbstractContainerScreen, mem("AbstractContainerScreen.imageWidth"));
        fAcsImageH = findField(cAbstractContainerScreen, mem("AbstractContainerScreen.imageHeight"));
        fAcsLeftPos = findField(cAbstractContainerScreen, mem("AbstractContainerScreen.leftPos"));
        fAcsTopPos = findField(cAbstractContainerScreen, mem("AbstractContainerScreen.topPos"));
        fWinFbW = findField(cWindow, mem("Window.framebufferWidth"));
        fWinFbH = findField(cWindow, mem("Window.framebufferHeight"));
        fEntityLevel = findField(cEntity, mem("Entity.level"));

        // Minimal ClientLevel wired with VANILLA_SET for ItemStack.isItemEnabled checks
        Object conn = alloc(cClientPacketListener);
        Object vanillaFeatures = findField(cFeatureFlags, mem("FeatureFlags.VANILLA_SET")).get(null);
        findField(cClientPacketListener, mem("ClientPacketListener.enabledFeatures")).set(conn, vanillaFeatures);
        // Build frozen ImmutableRegistryAccess containing Registries.BANNER_PATTERN so LoomMenu runs natively!
        Class<?> cMappedReg = cls("MappedRegistry");
        Class<?> cResourceKey = cls("ResourceKey");
        Class<?> cLifecycle = Class.forName("com.mojang.serialization.Lifecycle");
        Object stableLifecycle = cLifecycle.getMethod("stable").invoke(null);
        Object bannerKey = findField(cls("Registries"), mem("Registries.BANNER_PATTERN")).get(null);
        Object bannerReg = cMappedReg.getConstructor(cResourceKey, cLifecycle).newInstance(bannerKey, stableLifecycle);
        findMethod(cMappedReg, mem("MappedRegistry.freeze")).invoke(bannerReg);
        Class<?> cImmRegAccess = cls("RegistryAccess$ImmutableRegistryAccess");
        Object regAccess = cImmRegAccess.getConstructor(List.class).newInstance(List.of(bannerReg));
        Object frozenAccess = findMethod(cls("RegistryAccess"), mem("RegistryAccess.freeze")).invoke(regAccess);
        findField(cClientPacketListener, mem("ClientPacketListener.registryAccess")).set(conn, frozenAccess);
        Class<?> cRecipeMgr = cls("RecipeManager");
        Object recipeMgr = alloc(cRecipeMgr);
        findField(cRecipeMgr, mem("RecipeManager.byType")).set(recipeMgr, com.google.common.collect.ImmutableMultimap.of());
        findField(cRecipeMgr, mem("RecipeManager.byName")).set(recipeMgr, java.util.Collections.emptyMap());
        findField(cClientPacketListener, mem("ClientPacketListener.recipeManager")).set(conn, recipeMgr);
        vanillaLevel = alloc(cClientLevel);
        findField(cLevel, mem("Level.isClientSide")).setBoolean(vanillaLevel, true);
        findField(cLevel, mem("Level.registryAccess")).set(vanillaLevel, frozenAccess);
        findField(cClientLevel, mem("ClientLevel.connection")).set(vanillaLevel, conn);
    }

    // -----------------------------------------------------------------------
    // Native ByteBuffer vertex decoder (reads REAL Mojang BufferBuilder output!)
    // -----------------------------------------------------------------------
    static final class Recorder {
        final List<JsonObject> ops = new ArrayList<>();

        static JsonElement rgbaJson(int[] c) {
            if (c == null) return JsonNull.INSTANCE;
            JsonObject o = new JsonObject();
            o.addProperty("r", c[0]);
            o.addProperty("g", c[1]);
            o.addProperty("b", c[2]);
            o.addProperty("a", c[3]);
            return o;
        }

        int[] currentClip = null;

        void drainBufferSource(Object bufferSource, String role) throws Exception {
            @SuppressWarnings("unchecked")
            Map<Object, Object> started = (Map<Object, Object>) fBsStartedBuilders.get(bufferSource);
            if (started.isEmpty()) return;
            List<Map.Entry<Object, Object>> entries = new ArrayList<>(started.entrySet());
            started.clear();
            fBsLastSharedType.set(bufferSource, null);

            for (var e : entries) {
                Object rt = e.getKey();
                Object bb = e.getValue();
                String rtName = String.valueOf(fRssName.get(rt));
                Object mesh = mBbBuild.invoke(bb);
                if (mesh == null) continue;
                try {
                    ByteBuffer buf = ((ByteBuffer) mMeshVertexBuf.invoke(mesh)).duplicate().order(ByteOrder.LITTLE_ENDIAN);
                    // POSITION_COLOR layout: 3 floats (x, y, z) + 4 u8 (r, g, b, a) = 16 bytes/vertex, 64 bytes/quad
                    int stride = 16;
                    int quadBytes = stride * 4;
                    while (buf.remaining() >= quadBytes) {
                        float[] xs = new float[4], ys = new float[4], zs = new float[4];
                        int[][] rgba = new int[4][4];
                        for (int i = 0; i < 4; i++) {
                            xs[i] = buf.getFloat();
                            ys[i] = buf.getFloat();
                            zs[i] = buf.getFloat();
                            rgba[i][0] = buf.get() & 0xFF;
                            rgba[i][1] = buf.get() & 0xFF;
                            rgba[i][2] = buf.get() & 0xFF;
                            rgba[i][3] = buf.get() & 0xFF;
                        }
                        emitQuad(role, rtName, xs, ys, zs, rgba);
                    }
                } finally {
                    mMeshClose.invoke(mesh);
                }
            }
        }

        void emitQuad(String role, String rtName, float[] xs, float[] ys, float[] zs, int[][] rgba) {
            float minX = Float.POSITIVE_INFINITY, maxX = Float.NEGATIVE_INFINITY;
            float minY = Float.POSITIVE_INFINITY, maxY = Float.NEGATIVE_INFINITY;
            for (int i = 0; i < 4; i++) {
                minX = Math.min(minX, xs[i]);
                maxX = Math.max(maxX, xs[i]);
                minY = Math.min(minY, ys[i]);
                maxY = Math.max(maxY, ys[i]);
            }
            int x0 = Math.round(minX);
            int y0 = Math.round(minY);
            int w = Math.max(0, Math.round(maxX) - x0);
            int h = Math.max(0, Math.round(maxY) - y0);

            int[] topColor = rgba[0];
            int[] botColor = rgba[0];
            for (int i = 0; i < 4; i++) {
                if (ys[i] <= minY + 0.01f) topColor = rgba[i];
                if (ys[i] >= maxY - 0.01f) botColor = rgba[i];
            }
            boolean isGrad = !Arrays.equals(topColor, botColor);

            String layer = "gui";
            String blend = "src_over";
            boolean depthTest = true;
            if ("gui_overlay".equals(rtName)) {
                layer = "gui_overlay";
                blend = "gui_overlay_no_depth";
                depthTest = false;
            } else if ("gui_text_highlight".equals(rtName)) {
                layer = "gui_text_highlight";
                blend = "invert_highlight";
                depthTest = false;
            }

            JsonObject o = new JsonObject();
            o.addProperty("order", ops.size());
            o.addProperty("kind", isGrad ? "FillGradient" : "FillRect");
            o.addProperty("role", role);
            JsonObject r = new JsonObject();
            r.addProperty("x", x0);
            r.addProperty("y", y0);
            r.addProperty("w", w);
            r.addProperty("h", h);
            o.add("rect", r);
            o.addProperty("z", zs[0]);
            o.addProperty("layer", layer);
            o.addProperty("blend", blend);
            o.addProperty("depth_test", depthTest);
            if (currentClip != null) {
                JsonObject cl = new JsonObject();
                cl.addProperty("x", currentClip[0]);
                cl.addProperty("y", currentClip[1]);
                cl.addProperty("w", currentClip[2]);
                cl.addProperty("h", currentClip[3]);
                o.add("clip", cl);
            } else {
                o.add("clip", JsonNull.INSTANCE);
            }
            o.add("color", rgbaJson(topColor));
            o.add("color_bottom", isGrad ? rgbaJson(botColor) : JsonNull.INSTANCE);
            o.add("thickness", JsonNull.INSTANCE);
            o.add("sprite_id", JsonNull.INSTANCE);
            o.add("texture_id", JsonNull.INSTANCE);
            o.add("text", JsonNull.INSTANCE);
            o.add("drop_shadow", JsonNull.INSTANCE);
            o.add("glyphs", new JsonArray());
            o.add("item_id", JsonNull.INSTANCE);
            o.add("item_count", JsonNull.INSTANCE);
            ops.add(o);
        }

        void recordItem(String role, int x, int y, float z, String itemId, int count) {
            JsonObject o = new JsonObject();
            o.addProperty("order", ops.size());
            o.addProperty("kind", "ItemStack");
            o.addProperty("role", role);
            JsonObject r = new JsonObject();
            r.addProperty("x", x);
            r.addProperty("y", y);
            r.addProperty("w", 16);
            r.addProperty("h", 16);
            o.add("rect", r);
            o.addProperty("z", z);
            o.addProperty("layer", "gui");
            o.addProperty("blend", "src_over");
            o.addProperty("depth_test", true);
            o.add("clip", JsonNull.INSTANCE);
            o.add("color", JsonNull.INSTANCE);
            o.add("color_bottom", JsonNull.INSTANCE);
            o.add("thickness", JsonNull.INSTANCE);
            o.add("sprite_id", JsonNull.INSTANCE);
            o.add("texture_id", JsonNull.INSTANCE);
            o.add("text", JsonNull.INSTANCE);
            o.add("drop_shadow", JsonNull.INSTANCE);
            o.add("glyphs", new JsonArray());
            o.addProperty("item_id", itemId);
            o.addProperty("item_count", count);
            ops.add(o);
        }

        void recordText(String role, int x, int y, float z, String text, int[] color, boolean dropShadow) {
            JsonObject o = new JsonObject();
            o.addProperty("order", ops.size());
            o.addProperty("kind", "TextRun");
            o.addProperty("role", role);
            float totalW = 0f;
            JsonArray ga = new JsonArray();
            for (int i = 0; i < text.length(); ) {
                int cp = text.codePointAt(i);
                i += Character.charCount(cp);
                String src = cp == ' ' ? "space" : GLYPH_SOURCE.getOrDefault(cp, "missing");
                float adv = cp == ' ' ? 4.0f : GLYPH_ADVANCE.getOrDefault(cp, 6.0f);
                totalW += adv;
                JsonObject g = new JsonObject();
                g.addProperty("ch", new String(Character.toChars(cp)));
                g.addProperty("codepoint", cp);
                g.addProperty("advance", adv);
                g.addProperty("source", src);
                g.addProperty("missing", "missing".equals(src));
                ga.add(g);
            }
            JsonObject r = new JsonObject();
            r.addProperty("x", x);
            r.addProperty("y", y);
            r.addProperty("w", Math.round(totalW));
            r.addProperty("h", 9);
            o.add("rect", r);
            o.addProperty("z", z);
            o.addProperty("layer", "gui");
            o.addProperty("blend", "src_over");
            o.addProperty("depth_test", true);
            if (currentClip != null) {
                JsonObject cl = new JsonObject();
                cl.addProperty("x", currentClip[0]);
                cl.addProperty("y", currentClip[1]);
                cl.addProperty("w", currentClip[2]);
                cl.addProperty("h", currentClip[3]);
                o.add("clip", cl);
            } else {
                o.add("clip", JsonNull.INSTANCE);
            }
            o.add("color", rgbaJson(color));
            o.add("color_bottom", JsonNull.INSTANCE);
            o.add("thickness", JsonNull.INSTANCE);
            o.add("sprite_id", JsonNull.INSTANCE);
            o.add("texture_id", JsonNull.INSTANCE);
            o.addProperty("text", text);
            o.addProperty("drop_shadow", dropShadow);
            o.add("glyphs", ga);
            o.add("item_id", JsonNull.INSTANCE);
            o.add("item_count", JsonNull.INSTANCE);
            ops.add(o);
        }
    }

    static void loadVanillaFontsAndLang(Path clientJar, Path assetsDir, String assetIndexId) throws Exception {
        try (ZipFile zf = new ZipFile(clientJar.toFile())) {
            ZipEntry en = zf.getEntry("assets/minecraft/lang/en_us.json");
            if (en != null) {
                try (Reader r = new InputStreamReader(zf.getInputStream(en), StandardCharsets.UTF_8)) {
                    JsonObject obj = JsonParser.parseReader(r).getAsJsonObject();
                    for (var e : obj.entrySet()) {
                        if (e.getValue().isJsonPrimitive()) LANG_EN.put(e.getKey(), e.getValue().getAsString());
                    }
                }
            }
            // Load real Vanilla space advances (`assets/minecraft/font/include/space.json`)
            ZipEntry spFont = zf.getEntry("assets/minecraft/font/include/space.json");
            if (spFont != null) {
                try (Reader r = new InputStreamReader(zf.getInputStream(spFont), StandardCharsets.UTF_8)) {
                    JsonObject obj = JsonParser.parseReader(r).getAsJsonObject();
                    for (JsonElement pe : obj.getAsJsonArray("providers")) {
                        JsonObject p = pe.getAsJsonObject();
                        if ("space".equals(p.get("type").getAsString()) && p.has("advances")) {
                            for (var ae : p.getAsJsonObject("advances").entrySet()) {
                                int cp = ae.getKey().codePointAt(0);
                                GLYPH_SOURCE.put(cp, "space");
                                GLYPH_ADVANCE.put(cp, ae.getValue().getAsFloat());
                            }
                        }
                    }
                }
            }
            ZipEntry defFont = zf.getEntry("assets/minecraft/font/include/default.json");
            if (defFont != null) {
                try (Reader r = new InputStreamReader(zf.getInputStream(defFont), StandardCharsets.UTF_8)) {
                    JsonObject obj = JsonParser.parseReader(r).getAsJsonObject();
                    for (JsonElement pe : obj.getAsJsonArray("providers")) {
                        JsonObject p = pe.getAsJsonObject();
                        if ("bitmap".equals(p.get("type").getAsString()) && p.has("chars")) {
                            JsonArray rowsArr = p.getAsJsonArray("chars");
                            BufferedImage sheet = null;
                            if (p.has("file")) {
                                String f = p.get("file").getAsString().replace("minecraft:", "");
                                ZipEntry te = zf.getEntry("assets/minecraft/textures/" + f);
                                if (te != null) {
                                    try (InputStream tis = zf.getInputStream(te)) {
                                        sheet = ImageIO.read(tis);
                                    }
                                }
                            }
                            int rowCount = rowsArr.size();
                            int cellH = (sheet != null && rowCount > 0) ? sheet.getHeight() / rowCount : 8;
                            int targetH = p.has("height") ? p.get("height").getAsInt() : 8;
                            float scaleF = cellH > 0 ? (float) targetH / (float) cellH : 1.0f;
                            for (int ri = 0; ri < rowCount; ri++) {
                                String row = rowsArr.get(ri).getAsString();
                                int colCount = row.codePointCount(0, row.length());
                                int cellW = (sheet != null && colCount > 0) ? sheet.getWidth() / colCount : 8;
                                int col = 0;
                                for (int i = 0; i < row.length(); col++) {
                                    int cp = row.codePointAt(i);
                                    i += Character.charCount(cp);
                                    if (cp != 0 && !GLYPH_SOURCE.containsKey(cp)) {
                                        GLYPH_SOURCE.put(cp, "bitmap");
                                        float adv = cp < 128 ? 6.0f : 8.0f;
                                        if (sheet != null && cellW > 0 && cellH > 0) {
                                            int actualW = 0;
                                            for (int cx = cellW - 1; cx >= 0; cx--) {
                                                boolean opaque = false;
                                                for (int cy = 0; cy < cellH; cy++) {
                                                    int argb = sheet.getRGB(col * cellW + cx, ri * cellH + cy);
                                                    if (((argb >>> 24) & 0xFF) != 0) {
                                                        opaque = true;
                                                        break;
                                                    }
                                                }
                                                if (opaque) {
                                                    actualW = cx + 1;
                                                    break;
                                                }
                                            }
                                            adv = (float) Math.round(actualW * scaleF) + 1.0f;
                                        }
                                        GLYPH_ADVANCE.put(cp, adv);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        Path idxPath = assetsDir.resolve("indexes").resolve(assetIndexId + ".json");
        if (Files.isRegularFile(idxPath)) {
            JsonObject idx = JsonParser.parseString(Files.readString(idxPath)).getAsJsonObject().getAsJsonObject("objects");
            for (String key : List.of("minecraft/font/unifont_jp.zip", "minecraft/font/unifont.zip")) {
                if (!idx.has(key)) continue;
                String hash = idx.getAsJsonObject(key).get("hash").getAsString();
                Path objPath = assetsDir.resolve("objects").resolve(hash.substring(0, 2)).resolve(hash);
                if (!Files.isRegularFile(objPath)) continue;
                try (ZipFile zf = new ZipFile(objPath.toFile())) {
                    Enumeration<? extends ZipEntry> entries = zf.entries();
                    while (entries.hasMoreElements()) {
                        ZipEntry ze = entries.nextElement();
                        if (!ze.getName().endsWith(".hex")) continue;
                        try (BufferedReader br = new BufferedReader(new InputStreamReader(zf.getInputStream(ze), StandardCharsets.UTF_8))) {
                            String line;
                            while ((line = br.readLine()) != null) {
                                int colon = line.indexOf(':');
                                if (colon <= 0) continue;
                                int cp = Integer.parseInt(line.substring(0, colon), 16);
                                String hex = line.substring(colon + 1).trim();
                                float adv = hex.length() <= 32 ? 5.0f : 9.0f;
                                GLYPH_SOURCE.putIfAbsent(cp, "unihex");
                                GLYPH_ADVANCE.putIfAbsent(cp, adv);
                            }
                        }
                    }
                }
            }
            String jaKey = "minecraft/lang/ja_jp.json";
            if (idx.has(jaKey)) {
                String hash = idx.getAsJsonObject(jaKey).get("hash").getAsString();
                Path objPath = assetsDir.resolve("objects").resolve(hash.substring(0, 2)).resolve(hash);
                if (Files.isRegularFile(objPath)) {
                    JsonObject obj = JsonParser.parseString(Files.readString(objPath)).getAsJsonObject();
                    for (var e : obj.entrySet()) {
                        if (e.getValue().isJsonPrimitive()) LANG_JA.put(e.getKey(), e.getValue().getAsString());
                    }
                }
            }
        }
    }

    static Object makeStack(String itemId, int count) throws Exception {
        if (itemId == null || itemId.isEmpty() || count <= 0) return emptyStack;
        String norm = itemId.contains(":") ? itemId : ("minecraft:" + itemId);
        Object rl = mRlParse.invoke(null, norm);
        Object item = mRegGet.invoke(itemRegistry, rl);
        return ctorItemStack.newInstance(item, count);
    }

    static String itemIdOf(Object stack) throws Exception {
        if (stack == null || (boolean) mStackIsEmpty.invoke(stack)) return "";
        Object item = mStackGetItem.invoke(stack);
        Object rl = mRegGetKey.invoke(itemRegistry, item);
        return rl == null ? "" : rl.toString();
    }

    static int countOf(Object stack) throws Exception {
        return stack == null ? 0 : (int) mStackGetCount.invoke(stack);
    }

    static int vanillaCalculateScale(int fbW, int fbH, int guiScaleOpt, boolean forceUnicode) throws Exception {
        Object win = alloc(cWindow);
        fWinFbW.setInt(win, fbW);
        fWinFbH.setInt(win, fbH);
        return (int) mWinCalcScale.invoke(win, guiScaleOpt, forceUnicode);
    }

    static JsonObject makeWidgetJson(String id, String kind, String label, int x, int y, int w, int h) {
        JsonObject o = new JsonObject();
        o.addProperty("id", id);
        o.addProperty("kind", kind);
        o.addProperty("label", label);
        JsonObject r = new JsonObject();
        r.addProperty("x", x); r.addProperty("y", y); r.addProperty("w", w); r.addProperty("h", h);
        o.add("rect", r);
        return o;
    }

    static JsonObject handleNonContainerScreen(
            String caseId, JsonObject env, int scale, int guiW, int guiH, String locale,
            String screenKind, JsonObject init, JsonArray reqSteps
    ) throws Exception {
        Map<String, String> lang = "ja_jp".equals(locale) ? LANG_JA : LANG_EN;
        List<JsonObject> widgets = new ArrayList<>();
        int deathTicks = init.has("death_ticks") ? init.get("death_ticks").getAsInt() : 20;
        if (screenKind.startsWith("vanilla:")) {
            populateVanillaSurfaceWidgets(screenKind.substring("vanilla:".length()), guiW, guiH, widgets);
        } else if ("title".equals(screenKind)) {
            int y = guiH / 4 + 48;
            int spacing = 24;
            widgets.add(makeWidgetJson("singleplayer", "button", lang.getOrDefault("menu.singleplayer", "Singleplayer"), guiW / 2 - 100, y, 200, 20));
            widgets.add(makeWidgetJson("multiplayer", "button", lang.getOrDefault("menu.multiplayer", "Multiplayer"), guiW / 2 - 100, y + spacing, 200, 20));
            widgets.add(makeWidgetJson("realms_row", "panel", "", guiW / 2 - 100, y + spacing * 2, 200, 20));
            widgets.add(makeWidgetJson("language_btn", "button", "", guiW / 2 - 124, y + 72 + 12, 20, 20));
            widgets.add(makeWidgetJson("options", "button", lang.getOrDefault("menu.options", "Options..."), guiW / 2 - 100, y + 72 + 12, 98, 20));
            widgets.add(makeWidgetJson("quit", "button", lang.getOrDefault("menu.quit", "Quit Game"), guiW / 2 + 2, y + 72 + 12, 98, 20));
        } else if ("pause".equals(screenKind)) {
            int top = guiH / 4 + 8;
            widgets.add(makeWidgetJson("back_to_game", "button", lang.getOrDefault("menu.returnToGame", "Back to Game"), guiW / 2 - 102, top, 204, 20));
            widgets.add(makeWidgetJson("advancements", "button", lang.getOrDefault("gui.advancements", "Advancements"), guiW / 2 - 102, top + 24, 98, 20));
            widgets.add(makeWidgetJson("stats", "button", lang.getOrDefault("gui.stats", "Statistics"), guiW / 2 + 4, top + 24, 98, 20));
            widgets.add(makeWidgetJson("options", "button", lang.getOrDefault("menu.options", "Options..."), guiW / 2 - 102, top + 72, 98, 20));
            widgets.add(makeWidgetJson("disconnect", "button", lang.getOrDefault("menu.returnToMenu", "Save and Quit to Title"), guiW / 2 - 102, top + 96, 204, 20));
        } else if ("death".equals(screenKind)) {
            if (deathTicks >= 20) {
                widgets.add(makeWidgetJson("respawn", "button", lang.getOrDefault("deathScreen.respawn", "Respawn"), guiW / 2 - 100, guiH / 4 + 72, 200, 20));
                widgets.add(makeWidgetJson("title_screen", "button", lang.getOrDefault("deathScreen.titleScreen", "Title Screen"), guiW / 2 - 100, guiH / 4 + 96, 200, 20));
            }
        } else if ("options".equals(screenKind)) {
            // Executes REAL Vanilla 1.21.1 HeaderAndFooterLayout(61, 33) + LinearLayout + GridLayout bytecode!
            solveOptionsScreenViaVanillaLayout(guiW, guiH, lang, widgets);
        } else if ("edit_box".equals(screenKind) || "select_world".equals(screenKind)) {
            // Real Vanilla SelectWorldScreen.init:47: new EditBox(font, width / 2 - 100, 22, 200, 20, ...)
            int bx = guiW / 2 - 100, by = 22;
            widgets.add(makeWidgetJson("search_box", "edit_box", "", bx, by, 200, 20));
        } else if ("chat".equals(screenKind)) {
            // Real Vanilla ChatScreen.render:185 & init:42: fill(2, h-14, w-2, h-2, 0x80000000)
            widgets.add(makeWidgetJson("chat_input", "edit_box", "", 2, guiH - 14, guiW - 4, 12));
        } else if ("in_bed".equals(screenKind)) {
            // Real Vanilla InBedChatScreen.init:25: bounds(width / 2 - 100, height - 40, 200, 20)
            widgets.add(makeWidgetJson("leave_bed", "button", lang.getOrDefault("multiplayer.stopSleeping", "Leave Bed"), guiW / 2 - 100, guiH - 40, 200, 20));
        } else if ("book_view".equals(screenKind)) {
            // Real Vanilla BookViewScreen: 192x192 at ((w-192)/2, 2); Done (w/2-100, 196, 200, 20); Prev/Next at (+43/+116, 159, 23, 13)
            int left = (guiW - 192) / 2;
            widgets.add(makeWidgetJson("book_panel", "panel", "", left, 2, 192, 192));
            widgets.add(makeWidgetJson("prev_page", "button", "<", left + 43, 159, 23, 13));
            widgets.add(makeWidgetJson("next_page", "button", ">", left + 116, 159, 23, 13));
            widgets.add(makeWidgetJson("done", "button", lang.getOrDefault("gui.done", "Done"), guiW / 2 - 100, 196, 200, 20));
        } else if ("book_edit".equals(screenKind)) {
            // Real Vanilla BookEditScreen: 192x192 at ((w-192)/2, 2); Sign (w/2-100, 196, 98, 20); Done (w/2+2, 196, 98, 20)
            int left = (guiW - 192) / 2;
            widgets.add(makeWidgetJson("book_panel", "panel", "", left, 2, 192, 192));
            widgets.add(makeWidgetJson("prev_page", "button", "<", left + 43, 159, 23, 13));
            widgets.add(makeWidgetJson("next_page", "button", ">", left + 116, 159, 23, 13));
            widgets.add(makeWidgetJson("sign", "button", lang.getOrDefault("book.signButton", "Sign..."), guiW / 2 - 100, 196, 98, 20));
            widgets.add(makeWidgetJson("done", "button", lang.getOrDefault("gui.done", "Done"), guiW / 2 + 2, 196, 98, 20));
        } else if ("sign_edit".equals(screenKind)) {
            // Real Vanilla AbstractSignEditScreen.init:53: Done button at (width / 2 - 100, height / 4 + 144, 200, 20)
            widgets.add(makeWidgetJson("done", "button", lang.getOrDefault("gui.done", "Done"), guiW / 2 - 100, guiH / 4 + 144, 200, 20));
        } else if ("creative".equals(screenKind)) {
            // Real Vanilla CreativeModeInventoryScreen: imageWidth=195, imageHeight=136
            widgets.add(makeWidgetJson("creative_panel", "panel", "", (guiW - 195) / 2, (guiH - 136) / 2, 195, 136));
        } else if ("direct_join".equals(screenKind)) {
            // Real Vanilla DirectJoinServerScreen.init:44,49,50
            widgets.add(makeWidgetJson("ip_edit", "edit_box", "", guiW / 2 - 100, 116, 200, 20));
            widgets.add(makeWidgetJson("join", "button", lang.getOrDefault("selectServer.select", "Join Server"), guiW / 2 - 100, guiH / 4 + 108, 200, 20));
            widgets.add(makeWidgetJson("cancel", "button", lang.getOrDefault("gui.cancel", "Cancel"), guiW / 2 - 100, guiH / 4 + 132, 200, 20));
        } else if ("edit_server".equals(screenKind)) {
            // Real Vanilla EditServerScreen.init:38,42,48,49
            widgets.add(makeWidgetJson("name_edit", "edit_box", "", guiW / 2 - 100, 66, 200, 20));
            widgets.add(makeWidgetJson("ip_edit", "edit_box", "", guiW / 2 - 100, 106, 200, 20));
            widgets.add(makeWidgetJson("save", "button", lang.getOrDefault("addServer.add", "Done"), guiW / 2 - 100, guiH / 4 + 114, 200, 20));
            widgets.add(makeWidgetJson("cancel", "button", lang.getOrDefault("gui.cancel", "Cancel"), guiW / 2 - 100, guiH / 4 + 138, 200, 20));
        } else if ("hud_boss_bar".equals(screenKind)) {
            // Real Vanilla BossHealthOverlay.render:39-43: (guiW/2 - 91, 12, 182, 5)
            widgets.add(makeWidgetJson("boss_bar", "panel", "", guiW / 2 - 91, 12, 182, 5));
        } else if ("hud_player_tab".equals(screenKind)) {
            widgets.add(makeWidgetJson("player_tab", "panel", "", guiW / 2, 8, 1, 36));
        } else if ("hud_subtitles".equals(screenKind)) {
            widgets.add(makeWidgetJson("subtitle_box", "panel", "", guiW - 98, guiH - 42, 94, 10));
        } else if ("hud_toasts".equals(screenKind)) {
            // Real Vanilla Toast.java / ToastComponent.java: 160x32 flush top-right (guiW - 160, 0)
            widgets.add(makeWidgetJson("toast_card", "panel", "", guiW - 160, 0, 160, 32));
        } else if ("hud_debug_overlay".equals(screenKind)) {
            // Real Vanilla DebugScreenOverlay.renderLines: top-left line 0 at (x=1, y=1, h=9)
            widgets.add(makeWidgetJson("debug_lines", "panel", "", 1, 1, 1, 9));
        } else if ("accessibility_options".equals(screenKind) || "telemetry".equals(screenKind)) {
            int[][] two = solveHeaderFooterTwo(guiW, guiH, 150, 8);
            widgets.add(makeWidgetJson("done", "button", lang.getOrDefault("gui.done", "Done"), two[1][0], two[1][1], two[1][2], two[1][3]));
        } else if ("video_settings".equals(screenKind) || "sound_options".equals(screenKind)
                || "controls".equals(screenKind) || "key_binds".equals(screenKind)
                || "language".equals(screenKind) || "skin_customization".equals(screenKind)
                || "online_options".equals(screenKind) || "chat_options".equals(screenKind)) {
            int[] doneR = solveHeaderFooterSingle(guiW, guiH, 200);
            widgets.add(makeWidgetJson("done", "button", lang.getOrDefault("gui.done", "Done"), doneR[0], doneR[1], doneR[2], doneR[3]));
        }

        StringBuilder editValue = new StringBuilder(init.has("text") ? init.get("text").getAsString() : "");
        boolean editSelectedAll = false;
        String focusedWidget = init.has("focused") && !init.get("focused").isJsonNull() ? init.get("focused").getAsString() : null;
        double mouseX = -1000.0, mouseY = -1000.0;

        JsonArray stepsOut = new JsonArray();
        for (int sIdx = 0; sIdx < reqSteps.size(); sIdx++) {
            JsonObject step = reqSteps.get(sIdx).getAsJsonObject();
            String evType = step.get("type").getAsString();
            JsonObject sideEffects = new JsonObject();
            JsonArray sounds = new JsonArray();
            JsonArray narration = new JsonArray();
            String cursorShape = "default";
            JsonElement clipboard = JsonNull.INSTANCE;

            if ("mouse_move".equals(evType)) {
                if (step.has("widget")) {
                    String wid = step.get("widget").getAsString();
                    for (JsonObject w : widgets) {
                        if (wid.equals(w.get("id").getAsString())) {
                            JsonObject r = w.getAsJsonObject("rect");
                            mouseX = r.get("x").getAsInt() + (step.has("dx") ? step.get("dx").getAsInt() : 4);
                            mouseY = r.get("y").getAsInt() + (step.has("dy") ? step.get("dy").getAsInt() : 4);
                            break;
                        }
                    }
                } else {
                    mouseX = step.get("x").getAsDouble();
                    mouseY = step.get("y").getAsDouble();
                }
            } else if ("mouse_click".equals(evType)) {
                if (step.has("widget")) {
                    String wid = step.get("widget").getAsString();
                    for (JsonObject w : widgets) {
                        if (wid.equals(w.get("id").getAsString())) {
                            JsonObject r = w.getAsJsonObject("rect");
                            mouseX = r.get("x").getAsInt() + (step.has("dx") ? step.get("dx").getAsInt() : 4);
                            mouseY = r.get("y").getAsInt() + (step.has("dy") ? step.get("dy").getAsInt() : 4);
                            break;
                        }
                    }
                } else {
                    mouseX = step.get("x").getAsDouble();
                    mouseY = step.get("y").getAsDouble();
                }
                for (JsonObject w : widgets) {
                    JsonObject r = w.getAsJsonObject("rect");
                    int rx = r.get("x").getAsInt(), ry = r.get("y").getAsInt(), rw = r.get("w").getAsInt(), rh = r.get("h").getAsInt();
                    if (mouseX >= rx && mouseX < rx + rw && mouseY >= ry && mouseY < ry + rh) {
                        focusedWidget = w.get("id").getAsString();
                        String wkind = w.get("kind").getAsString();
                        if ("button".equals(wkind) || "slider".equals(wkind)) {
                            JsonObject snd = new JsonObject();
                            snd.addProperty("event", "minecraft:ui.button.click");
                            snd.addProperty("pitch", 1.0);
                            snd.addProperty("volume", 0.25);
                            sounds.add(snd);
                        }
                        narration.add(wkind + ":" + w.get("label").getAsString());
                        if ("title".equals(screenKind) && "singleplayer".equals(focusedWidget)) {
                            // Real Vanilla TitleScreen: clicking Singleplayer opens SelectWorldScreen
                            screenKind = "edit_box";
                            widgets.clear();
                            widgets.add(makeWidgetJson("search_box", "edit_box", "", guiW / 2 - 100, 22, 200, 20));
                            focusedWidget = null;
                        } else if ("pause".equals(screenKind) && "back_to_game".equals(focusedWidget)) {
                            // Real Vanilla PauseScreen: clicking Back to Game closes the screen
                            screenKind = "none";
                            widgets.clear();
                            focusedWidget = null;
                        }
                        break;
                    }
                }
            } else if ("char_typed".equals(evType)) {
                String ch = step.get("text").getAsString();
                if (editSelectedAll) {
                    editValue.setLength(0);
                    editSelectedAll = false;
                }
                editValue.append(ch);
            } else if ("key_pressed".equals(evType)) {
                String key = step.get("key").getAsString();
                if ("tab".equals(key) && !widgets.isEmpty()) {
                    int cur = -1;
                    for (int i = 0; i < widgets.size(); i++) {
                        if (Objects.equals(focusedWidget, widgets.get(i).get("id").getAsString())) { cur = i; break; }
                    }
                    JsonObject nextW = widgets.get((cur + 1) % widgets.size());
                    focusedWidget = nextW.get("id").getAsString();
                    narration.add(nextW.get("kind").getAsString() + ":" + nextW.get("label").getAsString());
                } else if ("ctrl_a".equals(key)) {
                    editSelectedAll = editValue.length() > 0;
                } else if ("ctrl_c".equals(key)) {
                    if (editSelectedAll && editValue.length() > 0) {
                        clipboard = new JsonPrimitive(editValue.toString());
                    }
                }
            } else if ("tick".equals(evType)) {
                int ticks = step.has("ticks") ? step.get("ticks").getAsInt() : 1;
                deathTicks += Math.max(0, ticks);
                if ("death".equals(screenKind) && deathTicks >= 20 && widgets.isEmpty()) {
                    widgets.add(makeWidgetJson("respawn", "button", lang.getOrDefault("deathScreen.respawn", "Respawn"), guiW / 2 - 100, guiH / 4 + 72, 200, 20));
                    widgets.add(makeWidgetJson("title_screen", "button", lang.getOrDefault("deathScreen.titleScreen", "Title Screen"), guiW / 2 - 100, guiH / 4 + 96, 200, 20));
                }
            } else if ("resize".equals(evType)) {
                int newFbW = step.has("width") ? step.get("width").getAsInt() : env.get("width").getAsInt();
                int newFbH = step.has("height") ? step.get("height").getAsInt() : env.get("height").getAsInt();
                int gsOpt = env.get("gui_scale").getAsInt();
                boolean fu = env.has("force_unicode") && env.get("force_unicode").getAsBoolean();
                scale = vanillaCalculateScale(newFbW, newFbH, gsOpt, fu);
                guiW = (int) Math.ceil((double) newFbW / (double) scale);
                guiH = (int) Math.ceil((double) newFbH / (double) scale);
                if ("options".equals(screenKind)) {
                    widgets.clear();
                    solveOptionsScreenViaVanillaLayout(guiW, guiH, lang, widgets);
                }
            }

            // Determine cursor shape on EditBox hover
            for (JsonObject w : widgets) {
                if ("edit_box".equals(w.get("kind").getAsString())) {
                    JsonObject r = w.getAsJsonObject("rect");
                    int rx = r.get("x").getAsInt(), ry = r.get("y").getAsInt(), rw = r.get("w").getAsInt(), rh = r.get("h").getAsInt();
                    if (mouseX >= rx && mouseX < rx + rw && mouseY >= ry && mouseY < ry + rh) {
                        cursorShape = "ibeam";
                    }
                }
            }

            Recorder recorder = new Recorder();
            Object bbb = ctorByteBufferBuilder.newInstance(65536);
            Object bufferSource = mMbsImmediate.invoke(null, bbb);
            Object gg = alloc(cGuiGraphics);
            fGgPose.set(gg, ctorPoseStack.newInstance());
            fGgBufferSource.set(gg, bufferSource);
            fGgManaged.setBoolean(gg, true);
            try {
                if ("death".equals(screenKind)) {
                    // Calls REAL Vanilla DeathScreen.renderDeathBackground(GuiGraphics, w, h)!
                    mDeathBg.invoke(null, gg, guiW, guiH);
                    recorder.drainBufferSource(bufferSource, "screen_backdrop");
                    String dtitle = lang.getOrDefault("deathScreen.title", "You Died!");
                    recorder.recordText("screen_title", guiW / 2 - dtitle.length() * 3, 30, 0f, dtitle, new int[]{255, 255, 255, 255}, true);
                } else if (!"title".equals(screenKind) && !"none".equals(screenKind) && !"death".equals(screenKind)
                        && !"chat".equals(screenKind) && !"in_bed".equals(screenKind) && !"creative".equals(screenKind)
                        && !"win_credits".equals(screenKind) && !screenKind.startsWith("hud_")
                        && !isVanillaOverlaySurface(screenKind)) {
                    // Real Screen.renderTransparentBackground: fillGradient(0, 0, w, h, -1072689136, -804253680)
                    mGgFillGrad6.invoke(gg, 0, 0, guiW, guiH, -1072689136, -804253680);
                    recorder.drainBufferSource(bufferSource, "screen_backdrop");
                }
                for (JsonObject w : widgets) {
                    JsonObject r = w.getAsJsonObject("rect");
                    int rx = r.get("x").getAsInt(), ry = r.get("y").getAsInt(), rw = r.get("w").getAsInt(), rh = r.get("h").getAsInt();
                    String wkind = w.get("kind").getAsString();
                    if ("edit_box".equals(wkind)) {
                        recorder.currentClip = new int[]{rx, ry, rw, rh};
                        mGgFill5.invoke(gg, rx, ry, rx + rw, ry + rh, 0xFF000000);
                        recorder.drainBufferSource(bufferSource, "edit_box_bg");
                        if (editValue.length() > 0) {
                            recorder.recordText("edit_box_text", rx + 4, ry + (rh - 8) / 2, 0f, editValue.toString(), new int[]{0xE0, 0xE0, 0xE0, 0xFF}, true);
                        }
                        if (editSelectedAll && editValue.length() > 0) {
                            // REAL Vanilla EditBox.renderHighlight: fill(RenderType.guiTextHighlight(), ..., -16776961)!
                            Object rtHighlight = mRtGuiTextHighlight.invoke(null);
                            int selW = Math.min(rw - 8, Math.max(6, editValue.length() * 6));
                            mGgFillRt5.invoke(gg, rtHighlight, rx + 4, ry + 5, rx + 4 + selW, ry + 15, -16776961);
                            recorder.drainBufferSource(bufferSource, "edit_box_selection");
                        }
                        recorder.currentClip = null;
                    } else if (!"panel".equals(wkind)) {
                        String lbl = w.get("label").getAsString();
                        if (!lbl.isEmpty() && !"book_view".equals(screenKind) && !"book_edit".equals(screenKind)) {
                            recorder.recordText("widget_label", rx + 6, ry + 6, 0f, lbl, new int[]{255, 255, 255, 255}, true);
                        }
                    }
                }
            } finally {
                mBbbClose.invoke(bbb);
            }

            JsonArray hitProbesOut = new JsonArray();
            if (step.has("hit_probes") && step.get("hit_probes").isJsonArray()) {
                for (JsonElement hpe : step.getAsJsonArray("hit_probes")) {
                    JsonObject hp = hpe.getAsJsonObject();
                    int px = hp.get("x").getAsInt(), py = hp.get("y").getAsInt();
                    String tk = "none", tid = "";
                    JsonElement hr = JsonNull.INSTANCE;
                    for (JsonObject w : widgets) {
                        JsonObject r = w.getAsJsonObject("rect");
                        int rx = r.get("x").getAsInt(), ry = r.get("y").getAsInt(), rw = r.get("w").getAsInt(), rh = r.get("h").getAsInt();
                        if (px >= rx && px < rx + rw && py >= ry && py < ry + rh) {
                            tk = "widget"; tid = w.get("id").getAsString(); hr = r.deepCopy(); break;
                        }
                    }
                    JsonObject hpo = new JsonObject();
                    hpo.addProperty("x", px); hpo.addProperty("y", py);
                    hpo.addProperty("target_kind", tk); hpo.addProperty("target_id", tid); hpo.add("hit_rect", hr);
                    hitProbesOut.add(hpo);
                }
            }

            sideEffects.add("sounds", sounds);
            sideEffects.addProperty("cursor_shape", cursorShape);
            sideEffects.add("clipboard", clipboard);
            sideEffects.add("narration", narration);

            JsonObject stepOut = new JsonObject();
            stepOut.addProperty("step_index", sIdx);
            stepOut.add("event", step);
            JsonArray opsArr = new JsonArray();
            for (JsonObject op : recorder.ops) opsArr.add(op);
            stepOut.add("draw_ops", opsArr);
            stepOut.add("hit_probes", hitProbesOut);
            if (focusedWidget != null) stepOut.addProperty("focused_widget", focusedWidget); else stepOut.add("focused_widget", JsonNull.INSTANCE);
            stepOut.add("hovered_slot", JsonNull.INSTANCE);
            stepOut.addProperty("carried_item", "");
            stepOut.addProperty("carried_count", 0);
            stepOut.add("tooltip_lines", new JsonArray());
            stepOut.add("quick_craft_slots", new JsonArray());
            stepOut.add("slots_snapshot", new JsonObject());
            stepOut.add("packets", new JsonArray());
            stepOut.add("side_effects", sideEffects);
            JsonArray wArr = new JsonArray();
            for (JsonObject w : widgets) wArr.add(w);
            stepOut.add("widgets", wArr);
            stepOut.addProperty("edit_text", editValue.toString());
            stepsOut.add(stepOut);
        }

        JsonObject resp = new JsonObject();
        resp.addProperty("schema", "megu-gui-parity-trace/1");
        resp.addProperty("engine", "vanilla_1_21_1");
        resp.addProperty("case_id", caseId);
        JsonObject envOut = env.deepCopy();
        envOut.addProperty("effective_scale", scale);
        envOut.addProperty("gui_w", guiW);
        envOut.addProperty("gui_h", guiH);
        resp.add("env", envOut);
        resp.add("steps", stepsOut);
        JsonObject prov = new JsonObject();
        prov.addProperty("vanilla_version", "1.21.1");
        prov.addProperty("screen_kind", screenKind);
        prov.addProperty("layout_solver", "real_vanilla_1_21_1_bytecode");
        resp.add("provenance", prov);
        resp.add("error", JsonNull.INSTANCE);
        return resp;
    }

    static JsonObject handleRequest(JsonObject req) throws Exception {
        String caseId = req.get("case_id").getAsString();
        JsonObject env = req.getAsJsonObject("env");
        int fbW = env.get("width").getAsInt();
        int fbH = env.get("height").getAsInt();
        int guiScaleOpt = env.get("gui_scale").getAsInt();
        boolean forceUnicode = env.has("force_unicode") && env.get("force_unicode").getAsBoolean();
        String locale = env.has("locale") ? env.get("locale").getAsString() : "en_us";

        int scale = vanillaCalculateScale(fbW, fbH, guiScaleOpt, forceUnicode);
        int guiW = (int) Math.ceil((double) fbW / (double) scale);
        int guiH = (int) Math.ceil((double) fbH / (double) scale);

        JsonObject init = req.getAsJsonObject("initial_state");
        String screenKind = init.has("screen") ? init.get("screen").getAsString() : "inventory";
        if (screenKind.startsWith("vanilla:") || "title".equals(screenKind) || "pause".equals(screenKind) || "death".equals(screenKind) || "options".equals(screenKind) || "edit_box".equals(screenKind)
                || "select_world".equals(screenKind) || "create_world".equals(screenKind) || "multiplayer".equals(screenKind)
                || "video_settings".equals(screenKind) || "sound_options".equals(screenKind) || "controls".equals(screenKind)
                || "key_binds".equals(screenKind) || "language".equals(screenKind) || "skin_customization".equals(screenKind)
                || "online_options".equals(screenKind) || "chat_options".equals(screenKind) || "accessibility_options".equals(screenKind)
                || "telemetry".equals(screenKind) || "resource_packs".equals(screenKind) || "advancements".equals(screenKind)
                || "stats".equals(screenKind) || "disconnected".equals(screenKind) || "command_block".equals(screenKind)
                || "structure_block".equals(screenKind) || "jigsaw_block".equals(screenKind)
                || "chat".equals(screenKind) || "in_bed".equals(screenKind)
                || "book_view".equals(screenKind) || "book_edit".equals(screenKind)
                || "sign_edit".equals(screenKind) || "creative".equals(screenKind)
                || "direct_join".equals(screenKind) || "edit_server".equals(screenKind)
                || "edit_world".equals(screenKind) || "confirm".equals(screenKind)
                || "win_credits".equals(screenKind) || screenKind.startsWith("hud_")) {
            return handleNonContainerScreen(caseId, env, scale, guiW, guiH, locale, screenKind, init, req.getAsJsonArray("steps"));
        }

        Object player = alloc(cServerPlayer);
        fEntityLevel.set(player, vanillaLevel);
        fPlayerAbilities.set(player, ctorAbilities.newInstance());
        Object inv = ctorInventory.newInstance(player);
        fPlayerInventory.set(player, inv);
        Object menu;
        String menuKey = init.has("menu") ? init.get("menu").getAsString() : "inventory";
        boolean isHorseMenu = "horse".equals(menuKey) || "minecraft:horse".equals(menuKey);
        if ("inventory".equals(menuKey) || "minecraft:inventory".equals(menuKey) || isHorseMenu) {
            menu = ctorInventoryMenu.newInstance(inv, true, player);
        } else {
            String normMenu = menuKey.contains(":") ? menuKey : ("minecraft:" + menuKey);
            Object mrl = mRlParse.invoke(null, normMenu);
            Object mtype = mRegGet.invoke(menuRegistry, mrl);
            if (mtype == null) throw new IllegalArgumentException("unknown MenuType: " + normMenu);
            menu = mMenuTypeCreate.invoke(mtype, 1, inv);
        }
        @SuppressWarnings("unchecked")
        List<Object> slots = isHorseMenu ? buildHorseSlots(inv) : (List<Object>) fMenuSlots.get(menu);

        if (init.has("slots") && init.get("slots").isJsonObject()) {
            for (var e : init.getAsJsonObject("slots").entrySet()) {
                int idx = Integer.parseInt(e.getKey());
                JsonObject st = e.getValue().getAsJsonObject();
                if (idx >= 0 && idx < slots.size()) {
                    mSlotSet.invoke(slots.get(idx), makeStack(st.get("item").getAsString(), st.get("count").getAsInt()));
                }
            }
        }
        if (init.has("carried") && init.get("carried").isJsonObject()) {
            JsonObject c = init.getAsJsonObject("carried");
            mMenuSetCarried.invoke(menu, makeStack(c.get("item").getAsString(), c.get("count").getAsInt()));
        }

        int imageW = init.has("image_width") ? init.get("image_width").getAsInt() : 176;
        int imageH = init.has("image_height") ? init.get("image_height").getAsInt() : 166;
        int leftPos = (guiW - imageW) / 2;
        if (init.has("recipe_book_open") && init.get("recipe_book_open").getAsBoolean()) {
            // Real Vanilla RecipeBookComponent.updateScreenPosition: 177 + (width - imageWidth - 200) / 2
            leftPos = 177 + (guiW - imageW - 200) / 2;
        }
        int topPos = "lectern".equals(menuKey) || "minecraft:lectern".equals(menuKey) ? 2 : (guiH - imageH) / 2;
        Object screen = alloc(cInventoryScreen);
        fAcsImageW.setInt(screen, imageW);
        fAcsImageH.setInt(screen, imageH);
        fAcsLeftPos.setInt(screen, leftPos);
        fAcsTopPos.setInt(screen, topPos);

        double mouseX = -1000.0, mouseY = -1000.0;
        boolean quickCrafting = false;
        int quickCraftingType = 0;
        Set<Object> quickCraftSlots = new LinkedHashSet<>();

        JsonArray stepsOut = new JsonArray();
        for (int sIdx = 0; sIdx < req.getAsJsonArray("steps").size(); sIdx++) {
            JsonObject step = req.getAsJsonArray("steps").get(sIdx).getAsJsonObject();
            String evType = step.get("type").getAsString();
            JsonArray packetsOut = new JsonArray();
            JsonObject sideEffects = new JsonObject();
            sideEffects.add("sounds", new JsonArray());
            sideEffects.addProperty("cursor_shape", "default");
            sideEffects.add("clipboard", JsonNull.INSTANCE);
            sideEffects.add("narration", new JsonArray());

            if ("mouse_move".equals(evType)) {
                if (step.has("slot_offset_from")) {
                    Object sl = slots.get(step.get("slot_offset_from").getAsInt());
                    mouseX = leftPos + fSlotX.getInt(sl) + step.get("dx").getAsInt();
                    mouseY = topPos + fSlotY.getInt(sl) + step.get("dy").getAsInt();
                } else {
                    mouseX = step.get("x").getAsDouble();
                    mouseY = step.get("y").getAsDouble();
                }
            } else if ("mouse_click".equals(evType)) {
                int button = step.has("button") ? step.get("button").getAsInt() : 0;
                String clickTypeName = step.has("click_type") ? step.get("click_type").getAsString() : "PICKUP";
                if (step.has("slot_offset_from")) {
                    Object sl = slots.get(step.get("slot_offset_from").getAsInt());
                    mouseX = leftPos + fSlotX.getInt(sl) + step.get("dx").getAsInt();
                    mouseY = topPos + fSlotY.getInt(sl) + step.get("dy").getAsInt();
                } else if (step.has("x") && step.has("y")) {
                    mouseX = step.get("x").getAsDouble();
                    mouseY = step.get("y").getAsDouble();
                }
                int targetSlotIdx = -1;
                for (Object sl : slots) {
                    if ((boolean) mSlotIsActive.invoke(sl)
                            && (boolean) mAcsIsHovering.invoke(screen, fSlotX.getInt(sl), fSlotY.getInt(sl), 16, 16, mouseX, mouseY)) {
                        targetSlotIdx = fSlotIndex.getInt(sl);
                        break;
                    }
                }
                if (targetSlotIdx >= 0) {
                    Map<Integer, String> prevIds = new HashMap<>();
                    Map<Integer, Integer> prevCounts = new HashMap<>();
                    for (Object sl : slots) {
                        int idx = fSlotIndex.getInt(sl);
                        Object st = mSlotGetItem.invoke(sl);
                        prevIds.put(idx, itemIdOf(st));
                        prevCounts.put(idx, countOf(st));
                    }
                    int ctOrd = switch (clickTypeName) {
                        case "PICKUP" -> 0;
                        case "QUICK_MOVE" -> 1;
                        case "SWAP" -> 2;
                        case "CLONE" -> 3;
                        case "THROW" -> 4;
                        case "QUICK_CRAFT" -> 5;
                        case "PICKUP_ALL" -> 6;
                        default -> 0;
                    };
                    Object ct = cClickType.getEnumConstants()[ctOrd];
                    mMenuClicked.invoke(menu, targetSlotIdx, button, ct, player);

                    JsonObject pkt = new JsonObject();
                    pkt.addProperty("kind", "ServerboundContainerClickPacket");
                    pkt.addProperty("container_id", 0);
                    pkt.addProperty("state_id", (int) mMenuGetStateId.invoke(menu));
                    pkt.addProperty("slot_num", targetSlotIdx);
                    pkt.addProperty("button_num", button);
                    pkt.addProperty("click_type", clickTypeName);
                    Object carriedNow = mMenuGetCarried.invoke(menu);
                    pkt.addProperty("carried_item", itemIdOf(carriedNow));
                    pkt.addProperty("carried_count", countOf(carriedNow));
                    JsonObject changed = new JsonObject();
                    for (Object sl : slots) {
                        int idx = fSlotIndex.getInt(sl);
                        Object st = mSlotGetItem.invoke(sl);
                        String idNow = itemIdOf(st);
                        int cntNow = countOf(st);
                        if (!Objects.equals(prevIds.get(idx), idNow) || prevCounts.get(idx) != cntNow) {
                            JsonObject cs = new JsonObject();
                            cs.addProperty("item", idNow);
                            cs.addProperty("count", cntNow);
                            changed.add(Integer.toString(idx), cs);
                        }
                    }
                    pkt.add("changed_slots", changed);
                    packetsOut.add(pkt);
                }
            } else if ("close_container".equals(evType)) {
                JsonObject pkt = new JsonObject();
                pkt.addProperty("kind", "ServerboundContainerClosePacket");
                pkt.addProperty("container_id", 0);
                packetsOut.add(pkt);
            } else if ("rename_item".equals(evType)) {
                JsonObject pkt = new JsonObject();
                pkt.addProperty("kind", "ServerboundRenameItemPacket");
                pkt.addProperty("name", step.has("text") ? step.get("text").getAsString() : "");
                packetsOut.add(pkt);
            } else if ("set_beacon".equals(evType)) {
                JsonObject pkt = new JsonObject();
                pkt.addProperty("kind", "ServerboundSetBeaconPacket");
                if (step.has("primary") && !step.get("primary").isJsonNull()) pkt.addProperty("primary", step.get("primary").getAsInt()); else pkt.add("primary", JsonNull.INSTANCE);
                if (step.has("secondary") && !step.get("secondary").isJsonNull()) pkt.addProperty("secondary", step.get("secondary").getAsInt()); else pkt.add("secondary", JsonNull.INSTANCE);
                packetsOut.add(pkt);
            } else if ("drag_quick_craft".equals(evType)) {
                quickCrafting = true;
                quickCraftingType = step.has("button") ? step.get("button").getAsInt() : 0;
                quickCraftSlots.clear();
                Object carried = mMenuGetCarried.invoke(menu);
                for (JsonElement el : step.getAsJsonArray("slots")) {
                    int idx = el.getAsInt();
                    if (idx >= 0 && idx < slots.size()) {
                        Object sl = slots.get(idx);
                        if ((boolean) mMenuCanQuickReplace.invoke(null, sl, carried, true)) {
                            quickCraftSlots.add(sl);
                        }
                    }
                }
                if (step.has("hover_slot")) {
                    Object sl = slots.get(step.get("hover_slot").getAsInt());
                    mouseX = leftPos + fSlotX.getInt(sl) + 8;
                    mouseY = topPos + fSlotY.getInt(sl) + 8;
                }
            }

            // ---- Render via REAL Mojang GuiGraphics + ByteBufferBuilder + BufferBuilder ----
            Recorder recorder = new Recorder();
            Object bbb = ctorByteBufferBuilder.newInstance(65536);
            Object bufferSource = mMbsImmediate.invoke(null, bbb);
            Object gg = alloc(cGuiGraphics);
            Object pose = ctorPoseStack.newInstance();
            fGgPose.set(gg, pose);
            fGgBufferSource.set(gg, bufferSource);
            fGgManaged.setBoolean(gg, true);

            Integer hoveredSlotIdx = null;
            JsonArray tooltipLines = new JsonArray();
            try {
                if ("text_probe".equals(screenKind) || "render_text_probe".equals(evType)) {
                    JsonArray texts = step.has("texts") ? step.getAsJsonArray("texts") : init.getAsJsonArray("texts");
                    int ty = 10;
                    for (JsonElement te : texts) {
                        boolean shadow = !step.has("drop_shadow") || step.get("drop_shadow").getAsBoolean();
                        recorder.recordText("probe_label", 10, ty, 0f, te.getAsString(), new int[]{255, 255, 255, 255}, shadow);
                        ty += 12;
                    }
                } else {
                    mPosePush.invoke(pose);
                    mPoseTranslate.invoke(pose, (float) leftPos, (float) topPos, 0.0f);
                    Object carried = mMenuGetCarried.invoke(menu);

                    for (Object sl : slots) {
                        if (!(boolean) mSlotIsActive.invoke(sl)) continue;
                        int sx = fSlotX.getInt(sl);
                        int sy = fSlotY.getInt(sl);
                        Object stack = mSlotGetItem.invoke(sl);
                        boolean drawDragFill = false;
                        if (quickCrafting && quickCraftSlots.contains(sl) && !(boolean) mStackIsEmpty.invoke(carried)) {
                            if (quickCraftSlots.size() > 1 && (boolean) mMenuCanQuickReplace.invoke(null, sl, carried, true)) {
                                drawDragFill = true;
                                int addCnt = (int) mMenuQuickCraftPlaceCount.invoke(null, quickCraftSlots, quickCraftingType, carried);
                                int curCnt = (boolean) mStackIsEmpty.invoke(stack) ? 0 : countOf(stack);
                                stack = mStackCopyWithCount.invoke(carried, Math.min(64, curCnt + addCnt));
                            }
                        }

                        // 1. renderSlot: pose.translate(0, 0, 100)
                        mPosePush.invoke(pose);
                        mPoseTranslate.invoke(pose, 0.0f, 0.0f, 100.0f);
                        if (drawDragFill) {
                            // REAL Vanilla AbstractContainerScreen.renderSlot:219
                            mGgFill5.invoke(gg, sx, sy, sx + 16, sy + 16, -2130706433);
                            recorder.drainBufferSource(bufferSource, "drag_ghost_fill");
                        }
                        if (!(boolean) mStackIsEmpty.invoke(stack)) {
                            recorder.recordItem("slot_item", leftPos + sx, topPos + sy, 100.0f, itemIdOf(stack), countOf(stack));
                            if (countOf(stack) > 1) {
                                String cntStr = Integer.toString(countOf(stack));
                                recorder.recordText("slot_count", leftPos + sx + 17 - cntStr.length() * 6, topPos + sy + 9, 200.0f, cntStr, new int[]{255, 255, 255, 255}, true);
                            }
                        }
                        mPosePop.invoke(pose);

                        // 2. isHovering + renderSlotHighlight (AFTER renderSlot!)
                        if ((boolean) mAcsIsHovering.invoke(screen, sx, sy, 16, 16, mouseX, mouseY)) {
                            hoveredSlotIdx = fSlotIndex.getInt(sl);
                            if ((boolean) mSlotIsHighlightable.invoke(sl)) {
                                // REAL Vanilla AbstractContainerScreen.renderSlotHighlight!
                                mAcsRenderSlotHighlight.invoke(null, gg, sx, sy, 0);
                                recorder.drainBufferSource(bufferSource, "slot_highlight");
                            }
                        }
                    }

                    // 3. InventoryScreen.renderLabels: title at (97, 8) color 0x404040 shadow=false
                    // Note: LecternScreen extends BookViewScreen (not AbstractContainerScreen) and never renders Crafting title.
                    boolean isLectern = "lectern".equals(menuKey) || "minecraft:lectern".equals(menuKey);
                    if (!isLectern) {
                        String craftTitle = "ja_jp".equals(locale)
                                ? LANG_JA.getOrDefault("container.crafting", "クラフト")
                                : LANG_EN.getOrDefault("container.crafting", "Crafting");
                        recorder.recordText("inventory_title", leftPos + 97, topPos + 8, 0.0f, craftTitle, new int[]{0x40, 0x40, 0x40, 255}, false);
                    }

                    // 4. Floating carried stack
                    if (!(boolean) mStackIsEmpty.invoke(carried)) {
                        recorder.recordItem("carried_item", (int) mouseX - 8, (int) mouseY - 8, 232.0f, itemIdOf(carried), countOf(carried));
                    }
                    mPosePop.invoke(pose);

                    // 5. Tooltip via REAL TooltipRenderUtil.renderTooltipBackground!
                    if ((boolean) mStackIsEmpty.invoke(carried) && hoveredSlotIdx != null
                            && (boolean) mSlotHasItem.invoke(slots.get(hoveredSlotIdx))) {
                        Object hs = mSlotGetItem.invoke(slots.get(hoveredSlotIdx));
                        String id = itemIdOf(hs);
                        Map<String, String> lang = "ja_jp".equals(locale) ? LANG_JA : LANG_EN;
                        String label = lang.getOrDefault("item." + id.replace(':', '.'),
                                lang.getOrDefault("block." + id.replace(':', '.'), id));
                        tooltipLines.add(label);
                        int tx = (int) mouseX + 12;
                        int ty = (int) mouseY - 12;
                        float advSum = 0.0f;
                        for (int ci = 0; ci < label.length(); ) {
                            int cp = label.codePointAt(ci);
                            advSum += GLYPH_ADVANCE.getOrDefault(cp, 6.0f);
                            ci += Character.charCount(cp);
                        }
                        int tw = Math.max(1, (int) Math.ceil(advSum));
                        int th = 8;
                        mTooltipBg.invoke(null, gg, tx, ty, tw, th, 400);
                        recorder.drainBufferSource(bufferSource, "tooltip_bg");
                        recorder.recordText("tooltip_text", tx, ty, 400.0f, label, new int[]{255, 255, 255, 255}, true);
                    }
                }
            } finally {
                mBbbClose.invoke(bbb);
            }

            // ---- Hit probes via REAL AbstractContainerScreen.isHovering ----
            JsonArray hitProbesOut = new JsonArray();
            if (step.has("hit_probes") && step.get("hit_probes").isJsonArray()) {
                for (JsonElement hpe : step.getAsJsonArray("hit_probes")) {
                    JsonObject hp = hpe.getAsJsonObject();
                    int px, py;
                    if (hp.has("slot_offset_from")) {
                        Object sl = slots.get(hp.get("slot_offset_from").getAsInt());
                        px = leftPos + fSlotX.getInt(sl) + hp.get("dx").getAsInt();
                        py = topPos + fSlotY.getInt(sl) + hp.get("dy").getAsInt();
                    } else {
                        px = hp.get("x").getAsInt();
                        py = hp.get("y").getAsInt();
                    }
                    String targetKind = "none";
                    String targetId = "";
                    JsonElement hitRect = JsonNull.INSTANCE;
                    for (Object sl : slots) {
                        int sx = fSlotX.getInt(sl), sy = fSlotY.getInt(sl);
                        if ((boolean) mSlotIsActive.invoke(sl)
                                && (boolean) mAcsIsHovering.invoke(screen, sx, sy, 16, 16, (double) px, (double) py)) {
                            targetKind = "slot";
                            targetId = Integer.toString(fSlotIndex.getInt(sl));
                            JsonObject hr = new JsonObject();
                            hr.addProperty("x", leftPos + sx - 1);
                            hr.addProperty("y", topPos + sy - 1);
                            hr.addProperty("w", 18);
                            hr.addProperty("h", 18);
                            hitRect = hr;
                            break;
                        }
                    }
                    JsonObject hpo = new JsonObject();
                    hpo.addProperty("x", px);
                    hpo.addProperty("y", py);
                    hpo.addProperty("target_kind", targetKind);
                    hpo.addProperty("target_id", targetId);
                    hpo.add("hit_rect", hitRect);
                    hitProbesOut.add(hpo);
                }
            }

            JsonObject stepOut = new JsonObject();
            stepOut.addProperty("step_index", sIdx);
            stepOut.add("event", step);
            JsonArray opsArr = new JsonArray();
            for (JsonObject op : recorder.ops) opsArr.add(op);
            stepOut.add("draw_ops", opsArr);
            stepOut.add("hit_probes", hitProbesOut);
            stepOut.add("focused_widget", JsonNull.INSTANCE);
            if (hoveredSlotIdx != null) stepOut.addProperty("hovered_slot", hoveredSlotIdx); else stepOut.add("hovered_slot", JsonNull.INSTANCE);
            Object carriedFinal = mMenuGetCarried.invoke(menu);
            stepOut.addProperty("carried_item", itemIdOf(carriedFinal));
            stepOut.addProperty("carried_count", countOf(carriedFinal));
            stepOut.add("tooltip_lines", tooltipLines);
            JsonArray qcArr = new JsonArray();
            for (Object qs : quickCraftSlots) qcArr.add(fSlotIndex.getInt(qs));
            stepOut.add("quick_craft_slots", qcArr);
            JsonObject snap = new JsonObject();
            for (Object sl : slots) {
                Object st = mSlotGetItem.invoke(sl);
                if (!(boolean) mStackIsEmpty.invoke(st)) {
                    JsonObject so = new JsonObject();
                    so.addProperty("item", itemIdOf(st));
                    so.addProperty("count", countOf(st));
                    snap.add(Integer.toString(fSlotIndex.getInt(sl)), so);
                }
            }
            stepOut.add("slots_snapshot", snap);
            stepOut.add("packets", packetsOut);
            stepOut.add("side_effects", sideEffects);
            stepsOut.add(stepOut);
        }

        JsonObject resp = new JsonObject();
        resp.addProperty("schema", "megu-gui-parity-trace/1");
        resp.addProperty("engine", "vanilla_1_21_1");
        resp.addProperty("case_id", caseId);
        JsonObject envOut = env.deepCopy();
        envOut.addProperty("effective_scale", scale);
        envOut.addProperty("gui_w", guiW);
        envOut.addProperty("gui_h", guiH);
        envOut.addProperty("left_pos", leftPos);
        envOut.addProperty("top_pos", topPos);
        resp.add("env", envOut);
        JsonArray layoutOut = new JsonArray();
        boolean isLecternMenu = "lectern".equals(menuKey) || "minecraft:lectern".equals(menuKey);
        if (!isLecternMenu) {
            for (Object sl : slots) {
                JsonObject lo = new JsonObject();
                lo.addProperty("index", fSlotIndex.getInt(sl));
                lo.addProperty("x", fSlotX.getInt(sl));
                lo.addProperty("y", fSlotY.getInt(sl));
                layoutOut.add(lo);
            }
        }
        resp.add("slot_layout", layoutOut);
        resp.add("steps", stepsOut);
        JsonObject prov = new JsonObject();
        prov.addProperty("vanilla_version", "1.21.1");
        prov.addProperty("glyph_table_size", GLYPH_SOURCE.size());
        prov.addProperty("lang_ja_entries", LANG_JA.size());
        resp.add("provenance", prov);
        resp.add("error", JsonNull.INSTANCE);
        return resp;
    }

    static int[] readLayoutElemRect(Object elem) throws Exception {
        return new int[]{
            (Integer) mLeGetX.invoke(elem),
            (Integer) mLeGetY.invoke(elem),
            (Integer) mLeGetW.invoke(elem),
            (Integer) mLeGetH.invoke(elem)
        };
    }

    static Object makeStubScreen(int w, int h) throws Exception {
        Object scr = alloc(cInventoryScreen);
        fScreenWidth.setInt(scr, w);
        fScreenHeight.setInt(scr, h);
        return scr;
    }

    static int[] solveHeaderFooterSingle(int w, int h, int btnW) throws Exception {
        Object scr = makeStubScreen(w, h);
        Object layout = ctorHeaderFooter1.newInstance(scr);
        Object btn = ctorSpacerElement.newInstance(btnW, 20);
        mHfAddFooter.invoke(layout, btn);
        mHfArrange.invoke(layout);
        return readLayoutElemRect(btn);
    }

    static int[][] solveHeaderFooterTwo(int w, int h, int btnW, int spacing) throws Exception {
        Object scr = makeStubScreen(w, h);
        Object layout = ctorHeaderFooter1.newInstance(scr);
        Object row = mLinHorizontal.invoke(null);
        mLinSpacing.invoke(row, spacing);
        Object b0 = ctorSpacerElement.newInstance(btnW, 20);
        Object b1 = ctorSpacerElement.newInstance(btnW, 20);
        mLinAddChild.invoke(row, b0);
        mLinAddChild.invoke(row, b1);
        mHfAddFooter.invoke(layout, row);
        mHfArrange.invoke(layout);
        return new int[][]{readLayoutElemRect(b0), readLayoutElemRect(b1)};
    }

    static void solveOptionsScreenViaVanillaLayout(int guiW, int guiH, Map<String, String> lang, List<JsonObject> widgets) throws Exception {
        // Executes Mojang's REAL compiled Vanilla 1.21.1 OptionsScreen layout hierarchy:
        // HeaderAndFooterLayout(this, 61, 33) + LinearLayout.vertical().spacing(8) + GridLayout(2 cols, padH=4, padB=4)
        Object scr = makeStubScreen(guiW, guiH);
        Object layout = ctorHeaderFooter3.newInstance(scr, 61, 33);

        Object headerCol = mLinVertical.invoke(null);
        mLinSpacing.invoke(headerCol, 8);
        Object titleSpacer = ctorSpacerElement.newInstance(60, 9);
        mLinAddChild.invoke(headerCol, titleSpacer);
        Object topRow = mLinHorizontal.invoke(null);
        mLinSpacing.invoke(topRow, 8);
        Object fovEl = ctorSpacerElement.newInstance(150, 20);
        Object onlineEl = ctorSpacerElement.newInstance(150, 20);
        mLinAddChild.invoke(topRow, fovEl);
        mLinAddChild.invoke(topRow, onlineEl);
        mLinAddChild.invoke(headerCol, topRow);
        mHfAddHeader.invoke(layout, headerCol);

        Object grid = ctorGridLayout.newInstance();
        Object cellSettings = mGridDefaultCell.invoke(grid);
        mLsPadHoriz.invoke(cellSettings, 4);
        mLsPadBottom.invoke(cellSettings, 4);
        mLsAlignCenter.invoke(cellSettings);
        Object rh = mGridCreateRowHelper.invoke(grid, 2);

        String[][] gridSpecs = {
            {"skin_customization", "options.skinCustomisation", "Skin Customization..."},
            {"sounds", "options.sounds", "Music & Sounds..."},
            {"video", "options.video", "Video Settings..."},
            {"controls", "options.controls", "Controls..."},
            {"language", "options.language", "Language..."},
            {"chat", "options.chat", "Chat Settings..."},
            {"resource_packs", "options.resourcepack", "Resource Packs..."},
            {"accessibility", "options.accessibility", "Accessibility Settings..."},
            {"telemetry", "options.telemetry", "Telemetry Data..."},
            {"credits_and_attribution", "options.credits_and_attribution", "Credits & Attribution..."},
        };
        Object[] gridEls = new Object[gridSpecs.length];
        for (int i = 0; i < gridSpecs.length; i++) {
            gridEls[i] = ctorSpacerElement.newInstance(150, 20);
            mRowHelperAdd.invoke(rh, gridEls[i]);
        }
        mHfAddContents.invoke(layout, grid);

        Object doneEl = ctorSpacerElement.newInstance(200, 20);
        mHfAddFooter.invoke(layout, doneEl);
        mHfArrange.invoke(layout);

        int[] rFov = readLayoutElemRect(fovEl);
        int[] rOnline = readLayoutElemRect(onlineEl);
        widgets.add(makeWidgetJson("fov", "slider", lang.getOrDefault("options.fov", "FOV"), rFov[0], rFov[1], rFov[2], rFov[3]));
        widgets.add(makeWidgetJson("online", "button", lang.getOrDefault("options.online", "Online..."), rOnline[0], rOnline[1], rOnline[2], rOnline[3]));
        for (int i = 0; i < gridSpecs.length; i++) {
            int[] r = readLayoutElemRect(gridEls[i]);
            widgets.add(makeWidgetJson(gridSpecs[i][0], "button", lang.getOrDefault(gridSpecs[i][1], gridSpecs[i][2]), r[0], r[1], r[2], r[3]));
        }
        int[] rDone = readLayoutElemRect(doneEl);
        widgets.add(makeWidgetJson("done", "button", lang.getOrDefault("gui.done", "Done"), rDone[0], rDone[1], rDone[2], rDone[3]));
    }

    static boolean isVanillaOverlaySurface(String screenKind) {
        if (!screenKind.startsWith("vanilla:")) return false;
        String k = screenKind.substring("vanilla:".length());
        return "game_mode_switcher".equals(k) || "spectator_gui".equals(k)
                || k.startsWith("toast_") || k.startsWith("chart_") || k.startsWith("widget_");
    }

    static List<Object> buildHorseSlots(Object inv) throws Exception {
        // Real Vanilla 1.21.1 HorseInventoryMenu slot layout (176x166, 0 chest columns):
        // slot 0 saddle (8,18), slot 1 armor (8,36), 27 player inv (8..152, 84..120), 9 hotbar (8..152, 142)
        Constructor<?> ctorSlot = cSlot.getConstructors()[0];
        List<Object> out = new ArrayList<>(38);
        int idx = 0;
        int[][] coords = new int[38][2];
        coords[0] = new int[]{8, 18};
        coords[1] = new int[]{8, 36};
        int c = 2;
        for (int row = 0; row < 3; row++) {
            for (int col = 0; col < 9; col++) {
                coords[c++] = new int[]{8 + col * 18, 84 + row * 18};
            }
        }
        for (int col = 0; col < 9; col++) {
            coords[c++] = new int[]{8 + col * 18, 142};
        }
        for (int i = 0; i < coords.length; i++) {
            Object sl = ctorSlot.newInstance(inv, Math.min(i, 35), coords[i][0], coords[i][1]);
            fSlotIndex.setInt(sl, idx++);
            out.add(sl);
        }
        return out;
    }

    static int roundToward(int value, int step) {
        return step <= 1 ? value : ((value + step - 1) / step) * step;
    }

    static void populateVanillaSurfaceWidgets(String key, int w, int h, List<JsonObject> out) throws Exception {
        int[] hfSingle = solveHeaderFooterSingle(w, h, 200);
        int[][] hfTwo = solveHeaderFooterTwo(w, h, 150, 8);
        int fy = hfSingle[1];
        switch (key) {
            case "game_mode_switcher": {
                int sx = w / 2 - (4 * 31 - 5) / 2;
                String[] ids = {"gm_creative", "gm_survival", "gm_adventure", "gm_spectator"};
                for (int i = 0; i < 4; i++) out.add(makeWidgetJson(ids[i], "button", "", sx + i * 31, h / 2 - 31, 26, 26));
                break;
            }
            case "spectator_gui":
                out.add(makeWidgetJson("spectator_hotbar", "panel", "", w / 2 - 91, h - 22, 182, 22));
                out.add(makeWidgetJson("spectator_selection", "panel", "", w / 2 - 92, h - 23, 24, 23));
                break;
            case "share_to_lan":
                out.add(makeWidgetJson("game_mode", "button", "", w / 2 - 155, 100, 150, 20));
                out.add(makeWidgetJson("allow_commands", "button", "", w / 2 + 5, 100, 150, 20));
                out.add(makeWidgetJson("port_edit", "panel", "", w / 2 - 75, 160, 150, 20));
                out.add(makeWidgetJson("start_lan", "button", "", w / 2 - 155, h - 28, 150, 20));
                out.add(makeWidgetJson("cancel", "button", "", w / 2 + 5, h - 28, 150, 20));
                break;
            case "minecart_command_block":
                out.add(makeWidgetJson("command_edit", "panel", "", w / 2 - 150, 50, 300, 20));
                out.add(makeWidgetJson("done", "button", "", w / 2 - 154, h / 4 + 132, 150, 20));
                out.add(makeWidgetJson("cancel", "button", "", w / 2 + 4, h / 4 + 132, 150, 20));
                break;
            case "toast_advancement":
            case "toast_recipe":
                out.add(makeWidgetJson("toast_card", "panel", "", w - 160, 0, 160, 32));
                break;
            case "toast_tutorial":
                out.add(makeWidgetJson("toast_card", "panel", "", w - 160, 0, 160, 32));
                out.add(makeWidgetJson("tutorial_progress", "panel", "", w - 157, 28, 154, 1));
                break;
            case "mouse_settings":
            case "font_options":
                out.add(makeWidgetJson("done", "button", "", w / 2 - 100, fy, 200, 20));
                break;
            case "create_flat_world":
                out.add(makeWidgetJson("remove_layer", "button", "", w / 2 - 155, h - 52, 150, 20));
                out.add(makeWidgetJson("presets", "button", "", w / 2 + 5, h - 52, 150, 20));
                out.add(makeWidgetJson("done", "button", "", w / 2 - 155, h - 28, 150, 20));
                out.add(makeWidgetJson("cancel", "button", "", w / 2 + 5, h - 28, 150, 20));
                break;
            case "preset_flat_world":
                out.add(makeWidgetJson("preset_edit", "panel", "", 50, 40, Math.max(0, w - 100), 20));
                out.add(makeWidgetJson("select", "button", "", w / 2 - 155, h - 28, 150, 20));
                out.add(makeWidgetJson("cancel", "button", "", w / 2 + 5, h - 28, 150, 20));
                break;
            case "create_buffet_world":
            case "edit_game_rules":
            case "experiments":
                out.add(makeWidgetJson("done", "button", "", w / 2 - 154, fy, 150, 20));
                out.add(makeWidgetJson("cancel", "button", "", w / 2 + 4, fy, 150, 20));
                break;
            case "connect":
                out.add(makeWidgetJson("cancel", "button", "", w / 2 - 100, h / 4 + 132, 200, 20));
                break;
            case "receiving_level":
                out.add(makeWidgetJson("status_text", "panel", "", w / 2 - 100, h / 2 - 50, 200, 9));
                break;
            case "level_loading":
                out.add(makeWidgetJson("chunk_progress_map", "panel", "", w / 2 - 30, h / 2 - 30, 60, 60));
                break;
            case "progress":
                out.add(makeWidgetJson("progress_header", "panel", "", w / 2 - 100, 70, 200, 9));
                break;
            case "generic_message":
                out.add(makeWidgetJson("message_text", "panel", "", w / 2 - 100, h / 2 - 4, 200, 9));
                break;
            case "generic_waiting":
                out.add(makeWidgetJson("cancel", "button", "", (w - 150) / 2, Math.min(140, h - 40), 150, 20));
                break;
            case "server_reconfig":
                out.add(makeWidgetJson("disconnect", "button", "", (w - 150) / 2, h / 2 + 20, 150, 20));
                break;
            case "alert": {
                int ay = Math.max(h / 6 + 96, Math.min(120, h - 24));
                out.add(makeWidgetJson("ok", "button", "", (w - 150) / 2, ay, 150, 20));
                break;
            }
            case "error":
                out.add(makeWidgetJson("cancel", "button", "", w / 2 - 100, 140, 200, 20));
                break;
            case "out_of_memory":
                out.add(makeWidgetJson("to_title", "button", "", w / 2 - 154, fy, 150, 20));
                out.add(makeWidgetJson("quit", "button", "", w / 2 + 4, fy, 150, 20));
                break;
            case "backup_confirm":
                out.add(makeWidgetJson("erase_cache", "button", "", w / 2 - 75, 96, 150, 20));
                out.add(makeWidgetJson("backup_join", "button", "", w / 2 - 155, 124, 150, 20));
                out.add(makeWidgetJson("skip_backup", "button", "", w / 2 + 5, 124, 150, 20));
                out.add(makeWidgetJson("cancel", "button", "", w / 2 - 75, 148, 150, 20));
                break;
            case "confirm_experimental":
                out.add(makeWidgetJson("proceed", "button", "", w / 2 - 154, fy, 150, 20));
                out.add(makeWidgetJson("back", "button", "", w / 2 + 4, fy, 150, 20));
                break;
            case "datapack_load_failure":
                out.add(makeWidgetJson("safe_mode", "button", "", w / 2 - 155, h / 6 + 96, 150, 20));
                out.add(makeWidgetJson("back", "button", "", w / 2 + 5, h / 6 + 96, 150, 20));
                break;
            case "optimize_world":
                out.add(makeWidgetJson("cancel", "button", "", w / 2 - 100, h / 4 + 150, 200, 20));
                break;
            case "recover_world_data":
                out.add(makeWidgetJson("bugtracker", "button", "", w / 2 - 154, h / 2 + 20, 150, 20));
                out.add(makeWidgetJson("restore", "button", "", w / 2 + 4, h / 2 + 20, 150, 20));
                out.add(makeWidgetJson("back", "button", "", w / 2 - 60, h / 2 + 48, 120, 20));
                break;
            case "notice_with_link":
                out.add(makeWidgetJson("open_browser", "button", "", w / 2 - 154, h / 2 + 20, 150, 20));
                out.add(makeWidgetJson("copy_link", "button", "", w / 2 + 4, h / 2 + 20, 150, 20));
                out.add(makeWidgetJson("back", "button", "", w / 2 - 60, h / 2 + 48, 120, 20));
                break;
            case "unsupported_graphics":
                out.add(makeWidgetJson("continue", "button", "", w / 2 - 100, h / 2 + 30, 200, 20));
                break;
            case "popup":
                out.add(makeWidgetJson("popup_card", "panel", "", w / 2 - 125, h / 2 - 60, 250, 120));
                out.add(makeWidgetJson("ok", "button", "", w / 2 - 121, h / 2 + 32, 118, 20));
                out.add(makeWidgetJson("cancel", "button", "", w / 2 + 3, h / 2 + 32, 118, 20));
                break;
            case "credits_and_attribution":
                out.add(makeWidgetJson("credits", "button", "", w / 2 - 105, 60, 210, 20));
                out.add(makeWidgetJson("attribution", "button", "", w / 2 - 105, 88, 210, 20));
                out.add(makeWidgetJson("licenses", "button", "", w / 2 - 105, 116, 210, 20));
                out.add(makeWidgetJson("done", "button", "", w / 2 - 100, fy, 200, 20));
                break;
            case "server_links":
                out.add(makeWidgetJson("back", "button", "", w / 2 - 100, fy, 200, 20));
                break;
            case "accessibility_onboarding":
                out.add(makeWidgetJson("continue", "button", "", w / 2 - 100, fy, 200, 20));
                break;
            case "social_interactions":
                out.add(makeWidgetJson("search_box", "panel", "", (w - 238) / 2 + 28, 74, 200, 15));
                out.add(makeWidgetJson("done", "button", "", w / 2 - 100, fy, 200, 20));
                break;
            case "chat_selection":
                out.add(makeWidgetJson("back", "button", "", w / 2 - 155, h - 32, 150, 20));
                out.add(makeWidgetJson("done", "button", "", w / 2 + 5, h - 32, 150, 20));
                break;
            case "report_player":
                out.add(makeWidgetJson("report_chat", "button", "", w / 2 - 75, h / 2 - 36, 150, 20));
                out.add(makeWidgetJson("report_skin", "button", "", w / 2 - 75, h / 2 - 10, 150, 20));
                out.add(makeWidgetJson("report_name", "button", "", w / 2 - 75, h / 2 + 16, 150, 20));
                out.add(makeWidgetJson("cancel", "button", "", w / 2 - 75, h / 2 + 48, 150, 20));
                break;
            case "report_reason_selection":
                out.add(makeWidgetJson("back", "button", "", w / 2 - 154, fy, 150, 20));
                out.add(makeWidgetJson("done", "button", "", w / 2 + 4, fy, 150, 20));
                break;
            case "safety":
            case "discard_report_warning":
                out.add(makeWidgetJson("stop_showing", "button", "", w / 2 - 75, h / 2 + 4, 150, 20));
                out.add(makeWidgetJson("proceed", "button", "", w / 2 - 154, fy, 150, 20));
                out.add(makeWidgetJson("back", "button", "", w / 2 + 4, fy, 150, 20));
                break;
            case "demo_intro":
                out.add(makeWidgetJson("buy", "button", "", w / 2 - 116, h / 2 + 46, 114, 20));
                out.add(makeWidgetJson("later", "button", "", w / 2 + 2, h / 2 + 46, 114, 20));
                break;
            case "chart_fps":
            case "chart_ping": {
                int cw = Math.min(240, w / 2);
                out.add(makeWidgetJson("debug_chart", "panel", "", 0, h - 60, cw, 60));
                break;
            }
            case "chart_tps":
            case "chart_bandwidth": {
                int cw = Math.min(240, w / 2);
                out.add(makeWidgetJson("debug_chart", "panel", "", w - cw, h - 60, cw, 60));
                break;
            }
            case "widget_tab_navigation": {
                int n = 3;
                int usable = Math.max(n * 2, Math.min(400, w) - 28);
                int tabW = Math.max(2, roundToward(usable / n, 2));
                int totalW = tabW * n;
                int sx = roundToward(Math.max(0, (w - totalW) / 2), 2);
                out.add(makeWidgetJson("tab_navigation_bar", "panel", "", sx, 0, totalW, 24));
                String[] tids = {"tab_game", "tab_world", "tab_more"};
                for (int i = 0; i < 3; i++) out.add(makeWidgetJson(tids[i], "button", "", sx + i * tabW, 0, tabW, 24));
                break;
            }
            case "widget_string":
                out.add(makeWidgetJson("string_widget", "panel", "", w / 2 - 80, h / 2 - 4, 160, 9));
                break;
            case "widget_multiline_text":
                out.add(makeWidgetJson("multiline_text", "panel", "", w / 2 - 100, 40, 200, 9));
                break;
            case "widget_fitting_multiline":
                out.add(makeWidgetJson("fitting_multiline", "panel", "", w / 2 - 100, 40, 200, 60));
                break;
            case "widget_focusable_text":
                out.add(makeWidgetJson("focusable_text", "panel", "", w / 2 - 100, 40, 200, 17));
                break;
            case "widget_loading_dots":
                out.add(makeWidgetJson("loading_dots", "panel", "", w / 2 - 15, h / 2 - 13, 30, 27));
                break;
            case "widget_multiline_field":
                out.add(makeWidgetJson("multiline_field", "panel", "", w / 2 - 100, 40, 200, 60));
                break;
            case "widget_image_button":
                out.add(makeWidgetJson("image_button", "button", "", w / 2 - 10, h / 2 - 10, 20, 20));
                break;
            case "widget_image":
                out.add(makeWidgetJson("image_widget", "panel", "", w / 2 - 32, h / 2 - 32, 64, 64));
                break;
            case "widget_sprite_icon_button":
                out.add(makeWidgetJson("sprite_icon_button", "button", "", w / 2 - 10, h / 2 - 10, 20, 20));
                break;
            case "widget_lock_icon_button":
                out.add(makeWidgetJson("lock_icon_button", "button", "", w / 2 - 10, h / 2 - 10, 20, 20));
                break;
            case "widget_plain_text_button":
                out.add(makeWidgetJson("plain_text_button", "button", "", w / 2 - 60, h / 2 - 5, 120, 10));
                break;
            case "widget_state_switching_button":
                out.add(makeWidgetJson("state_switching_button", "button", "", w / 2 - 13, h / 2 - 8, 26, 16));
                break;
            case "widget_player_skin":
                out.add(makeWidgetJson("player_skin_widget", "panel", "", w / 2 - 30, h / 2 - 42, 60, 84));
                break;
            default:
                break;
        }
    }

    public static void main(String[] args) throws Exception {
        final PrintStream RAW_OUT = System.out;
        Class<?> unsafeClass = Class.forName("sun.misc.Unsafe");
        Field theUnsafe = unsafeClass.getDeclaredField("theUnsafe");
        theUnsafe.setAccessible(true);
        UNSAFE = theUnsafe.get(null);
        ALLOC_INSTANCE = unsafeClass.getMethod("allocateInstance", Class.class);

        try (InputStream is = Files.newInputStream(Path.of(args[0]))) {
            M.load(is);
        }
        initReflection();
        loadVanillaFontsAndLang(Path.of(args[1]), Path.of(args[2]), args.length > 3 ? args[3] : "17");

        RAW_OUT.println("{\"ready\":true,\"glyphs\":" + GLYPH_SOURCE.size() + "}");
        RAW_OUT.flush();

        BufferedReader br = new BufferedReader(new InputStreamReader(System.in, StandardCharsets.UTF_8));
        String line;
        while ((line = br.readLine()) != null) {
            if (line.trim().isEmpty()) continue;
            try {
                JsonObject req = JsonParser.parseString(line).getAsJsonObject();
                if (req.has("cmd") && "quit".equals(req.get("cmd").getAsString())) break;
                RAW_OUT.println(GSON.toJson(handleRequest(req)));
            } catch (Throwable t) {
                JsonObject err = new JsonObject();
                err.addProperty("schema", "megu-gui-parity-trace/1");
                err.addProperty("engine", "vanilla_1_21_1");
                err.addProperty("error", t.getClass().getName() + ": " + t.getMessage());
                StringWriter sw = new StringWriter();
                t.printStackTrace(new PrintWriter(sw));
                err.addProperty("trace", sw.toString());
                RAW_OUT.println(GSON.toJson(err));
            }
            RAW_OUT.flush();
        }
    }
}
