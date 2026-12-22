# Test window for desktop/tests.rs with the engine of Telegram. It opens without taking the focus.
import os
import sys

from PySide6.QtCore import QRect, Qt
from PySide6.QtGui import QColor, QPainter
from PySide6.QtWidgets import QApplication, QMenu, QWidget


class People(QWidget):
    """Draws its rows itself and knows the row only from the mouse, as Telegram does."""

    def __init__(self, parent):
        super().__init__(parent)
        self.setMouseTracking(True)
        self.setAccessibleName("Anna")
        self.over = self.pressed = -1

    def row(self, event):
        return int(event.position().y()) // 50

    def mouseMoveEvent(self, event):
        self.over = self.row(event)

    def leaveEvent(self, event):
        self.over = -1

    def mousePressEvent(self, event):
        self.over = self.pressed = self.row(event)

    def mouseReleaseEvent(self, event):
        if event.button() == Qt.LeftButton and self.pressed == self.over >= 0:
            self.window().setWindowTitle(f"GLaGOL qt {os.getpid()} chosen {self.pressed}")

    def paintEvent(self, event):
        painter = QPainter(self)
        painter.fillRect(self.rect(), QColor("white"))
        painter.fillRect(QRect(0, 50, self.width(), 50), QColor("red"))


class Window(QWidget):
    def __init__(self):
        super().__init__()
        self.setWindowTitle(f"GLaGOL qt {os.getpid()}")
        self.setAttribute(Qt.WA_ShowWithoutActivating)
        self.setGeometry(200, 200, 500, 400)
        self.people = People(self)
        self.people.setGeometry(100, 50, 300, 200)
        self.people.hide()

    def contextMenuEvent(self, event):
        self.menu = QMenu(self)
        self.menu.addAction("Reply")
        self.menu.addAction("Forward", self.people.show)
        self.menu.popup(event.globalPos())


app = QApplication(sys.argv)
window = Window()
window.show()
app.exec()
